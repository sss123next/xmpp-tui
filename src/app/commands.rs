//! Диспетчер команд: `/slash`-обработка, COMMAND_HELP, отправка сообщений.
//!
//! Подмодуль `app`: вызывается из `app::handle_command` и App-методов.

use super::*;
use crate::xmpp::XmppCommand;
use tokio::sync::mpsc;

// id исходящим сообщениям выдаёт xmpp-слой (`crate::xmpp::next_message_id`):
// генератор обязан быть один на программу, иначе два счётчика с одним pid выдают
// одинаковые id уже внутри одного запуска, а `@id` сообщения — ключ дедупа в
// `message_ids`, и столкнувшиеся станции гаснут одна за другой.

/// Разбивает тело сообщения на части не длиннее `max_bytes` байт.
///
/// Границу ищем на ПОСЛЕДНЕМ пробеле внутри окна, а не ровно на `max_bytes`:
/// оборванное посреди слова сообщение ещё можно прочитать, оборванное посреди
/// URL бесполезно в обеих половинах — «…/docs/xmu» + «pp.org/…» не открывает
/// ничего. Если пробела в окне нет (base64, CJK, одна длинная строка), режем
/// по границе символа: иначе в лимит не уложиться вовсе.
///
/// Символ, а не графемный кластер: `unicode-segmentation` в зависимостях нет,
/// а расщеплённый ZWJ-emoji — испорченный вид, но не паника и не потеря байт;
/// граница символа валидна для UTF-8 всегда. Пробел, на котором резали,
/// остаётся в предыдущей части — так `chunks.join("") == text`, ни один байт
/// сообщения не теряется и не удваивается.
pub fn split_message(text: &str, max_bytes: usize) -> Vec<String> {
    if max_bytes == 0 || text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut rest = text;
    while rest.len() > max_bytes {
        // Правая граница последнего символа, целиком влезающего в окно, и
        // позиция последнего пробела перед ней.
        let mut cut = 0usize;
        let mut last_space: Option<usize> = None;
        for (i, c) in rest.char_indices() {
            if i + c.len_utf8() > max_bytes {
                break;
            }
            cut = i + c.len_utf8();
            if c.is_whitespace() {
                last_space = Some(i);
            }
        }
        // `last_space > 0`: до пробела обязано быть что резать, иначе первой
        // частью уехал бы одинокий пробел.
        let mut end = match last_space {
            Some(s) if s > 0 && s + 1 <= cut => s + 1,
            _ => cut,
        };
        if end == 0 {
            // Окно меньше одного символа (лимит короче многобайтного символа):
            // берём символ целиком. Часть выйдет длиннее лимита — единственный
            // способ не зациклиться и не выбросить байты.
            end = rest.chars().next().map_or(rest.len(), |c| c.len_utf8());
        }
        chunks.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        chunks.push(rest.to_string());
    }
    chunks
}

/// Контекст команды архива: активная вкладка плюс аргумент.
///
/// Списки целей — те же, из чего строится Tab-дополнение (ростер + открытые
/// чаты, закладки + открытые комнаты), чтобы `/mam fillgaps pe<Tab>` и
/// `/mam fillgaps pe` искали по одному списку, а не по двум похожим.
fn mam_scope_for(
    app: &mut App,
    arg: &str,
) -> Result<crate::mam::MamScope, crate::mam::MamScopeError> {
    app.update_jid_candidates();
    let (kind, jid) = {
        let buf = app.buffers.active();
        (buf.kind, buf.jid.clone())
    };
    crate::mam::mam_scope(
        kind,
        jid.as_deref(),
        arg,
        &app.jid_candidates,
        &app.muc_candidates,
    )
}

/// Комната ли этот адрес — с учётом закладок.
///
/// `conversation_is_a_room` видит только открытую вкладку, а глобальный режим
/// просит архив и у комнат, которые ещё не открывали. Ошибка стоит дорого:
/// личный `with`-фильтр, применённый к комнате, означает пустой ответ сервера.
fn mam_archive_target_is_room(app: &App, target: &Jid) -> bool {
    let bare = target.to_bare().to_string();
    conversation_is_a_room(app, target)
        || app
            .muc_candidates
            .iter()
            .any(|c| crate::ui::same_conversation(c, &bare))
        || app.bookmarks.iter().any(|b| b.room == target.to_bare())
}

/// Старейшая загруженная метка разговора — по буферу цели, а не по активной
/// вкладке: в глобальном режиме целей несколько, и чужая `oldest_stamp` чужую
/// дыру не описывает.
fn mam_buffer_oldest(app: &App, target: &Jid, groupchat: bool) -> Option<i64> {
    let bare = target.to_bare().to_string();
    let wanted = if groupchat {
        BufferKind::Muc
    } else {
        BufferKind::Chat
    };
    app.buffers
        .buffers
        .iter()
        .filter(|b| b.kind == wanted)
        .find(|b| b.jid.as_deref().is_some_and(|j| crate::ui::same_conversation(j, &bare)))
        .and_then(|b| b.oldest_stamp)
}

/// Строки событий движка — в ленту.
fn mam_push_events(app: &mut App, result: &crate::mam::MamResult) {
    for event in &result.events {
        if let MamEvent::Progress { message, .. } | MamEvent::Complete { message, .. } = event {
            active_chat_log_mut(app).push(message.clone());
        }
    }
}

/// Отправить `body` по адресу `target`. Возвращает `true`, если команда ушла в
/// XMPP-задачу. Неразбираемый адрес — псевдо-JID search-буфера (`search:…`) или
/// банальная опечатка — обязан быть виден в логе: `tracing::error!` сам по себе
/// означает молча потерянное сообщение.
pub fn send_to_target(
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
    target: &str,
    body: String,
) -> bool {
    // Тело из одних пробелов — не сообщение: такая станция выглядит у
    // собеседника пустым пузырём, а в комнате читается как спам. Проверка здесь,
    // а не в ветках диспетчера: сюда сходятся Enter, `/say` и `/msg`, так что
    // «одна дорога» не разъезжается на три по-разному проверяющих правила.
    if body.trim().is_empty() {
        tracing::debug!("Пустое тело для '{target}' — не отправляем");
        active_chat_log_mut(app).push(format!("⚠ Not sent to '{target}': empty message"));
        return false;
    }
    match target.parse::<xmpp_parsers::jid::Jid>() {
        Ok(to) => {
            let groupchat = conversation_is_a_room(app, &to);

            // Авторазбивка длинных сообщений
            let max_size = app.ui.max_message_size;
            let chunks = if max_size > 0 && body.len() > max_size {
                let chunks = split_message(&body, max_size);
                active_chat_log_mut(app).push(format!(
                    "✂ Message too long ({len} > {max} bytes), splitting into {n} parts",
                    len = body.len(),
                    max = max_size,
                    n = chunks.len()
                ));
                chunks
            } else {
                vec![body]
            };

            for (i, chunk) in chunks.iter().enumerate() {
                let part_suffix = if chunks.len() > 1 {
                    format!(" (part {}/{})", i + 1, chunks.len())
                } else {
                    String::new()
                };
                let echo_body = format!("{chunk}{part_suffix}");

                let msg_id = crate::xmpp::next_message_id();

                let _ = cmd_tx.send(XmppCommand::SendMessage {
                    to: to.clone(),
                    body: chunk.clone(),
                    groupchat,
                    id: Some(msg_id.clone()),
                });

                // Локальное эхо для каждой части
                let key = conversation_key(&app.buffers, &to);
                let buf_idx = app.buffers.get_or_create_chat(&key);
                let ts = app.now_formatted();
                let echo_line = format!("[{ts}] <me> {echo_body}");
                app.buffers.push_message(buf_idx, echo_line.clone());

                // XEP-0184: запоминаем само сообщение, а не его индекс — к
                // приходу квитанции строка может уехать из буфера (trim,
                // `/clear`, MAM-backfill сдвигает индексы вверх).
                if !groupchat {
                    app.pending_receipts.insert(msg_id, (key, echo_line));
                }
            }
            true
        }
        Err(e) => {
            tracing::error!("Invalid target JID '{target}': {e}");
            active_chat_log_mut(app).push(format!("⚠ Not sent to '{target}': not a JID ({e})"));
            false
        }
    }
}

pub fn send_chat(input: String, app: &mut App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    match app.current_target.clone() {
        Some(target) => {
            send_to_target(app, cmd_tx, &target, input);
        }
        None => {
            tracing::warn!("No target set — use /msg <jid> first");
            active_chat_log_mut(app).push("ℹ No target set — use /msg <jid> <text>".into());
        }
    }
}

/// Отправить то, что стоит во вводной зоне: одна дорога для Enter.
///
/// Пробельный ввод — не сообщение. Он не уходит наружу (см. [`send_to_target`])
/// и не попадает в историю: `push_history` при переполнении сдвигает голову, и
/// несколько пустых строк вытеснили бы настоящие записи, оставив вместо истории
/// мусор, который ещё и листается стрелками вверх/вниз.
pub fn submit_input(app: &mut App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    let text = app.input.lines().join("\n");
    if !text.trim().is_empty() {
        app.push_history(&text);
        if text.starts_with('/') {
            handle_command(&text, app, cmd_tx);
        } else {
            send_chat(text, app, cmd_tx);
        }
    }
    app.input.clear();
}

/// Справка об одной команде: строка для `/help` и подсказка для вызова без
/// аргументов.
#[derive(Debug, Clone, Copy)]
pub struct CommandHelp {
    /// Имя без ведущего `/` — им же ищется совпадение со списком Tab-дополнения.
    pub name: &'static str,
    pub usage: &'static str,
    pub about: &'static str,
    /// Обязательны ли аргументы: если да, вызов без них приходит в ветку `_`.
    pub requires_args: bool,
}

/// Единственный список команд — и для `/help`, и для подсказки «команда без
/// аргументов», и для `/config example`.
///
/// Раньше справка была набором литералов внутри ветки `/help`, а подсказка —
/// отдельными ветками `/search` и `/topic`, то есть только там, где автор о ней
/// вспомнил. Команды с guard'ом `!args.is_empty()` (`/say`, `/target`, `/join`,
/// `/leave`, `/theme`) без аргументов проваливались в `_` и человек читал
/// «Unknown: /theme. Try /help» о команде, которую диспетчер знает. Теперь обе
/// ветки читают эту таблицу: расходиться нечему.
pub const COMMAND_HELP: &[CommandHelp] = &[
    CommandHelp {
        name: "msg",
        usage: "/msg <jid> <text>",
        about: "send to JID",
        requires_args: true,
    },
    CommandHelp {
        name: "target",
        usage: "/target <jid>",
        about: "set current target",
        requires_args: true,
    },
    CommandHelp {
        name: "say",
        usage: "/say <text>",
        about: "send to current target",
        requires_args: true,
    },
    CommandHelp {
        name: "search",
        usage: "/search <words> [jid] [myself] [from:<jid>] [after:<date>] [before:<date>]",
        about: "search message history",
        requires_args: true,
    },
    CommandHelp {
        name: "join",
        usage: "/join <room> [nick]",
        about: "join MUC",
        requires_args: true,
    },
    CommandHelp {
        name: "leave",
        usage: "/leave <room>",
        about: "leave MUC",
        requires_args: true,
    },
    CommandHelp {
        name: "topic",
        usage: "/topic <text>",
        about: "set room topic",
        requires_args: true,
    },
    CommandHelp {
        name: "nick",
        usage: "/nick <nick>",
        about: "change our nick in the current room",
        requires_args: true,
    },
    CommandHelp {
        name: "muc",
        usage: "/muc <join|leave|nick|topic|occupants|bookmark|bookmarks>",
        about: "room commands; in a room the bare verbs work without the prefix",
        requires_args: true,
    },
    CommandHelp {
        name: "mood",
        usage: "/mood [name] [text]",
        about: "show/set mood (XEP-0107)",
        requires_args: false,
    },
    CommandHelp {
        name: "status",
        usage: "/status [chat|away|dnd|xa] [message]",
        about: "show/set presence status (show + message)",
        requires_args: false,
    },
    CommandHelp {
        name: "bookmarks",
        usage: "/bookmarks",
        about: "list PEP bookmarks (XEP-0402)",
        requires_args: false,
    },
    CommandHelp {
        name: "bookmark",
        usage: "/bookmark <room> [--name N] [--nick N] [--password P] [--autojoin yes/no]",
        about: "add/update/remove bookmark (--remove room)",
        requires_args: true,
    },
    CommandHelp {
        name: "ox",
        usage: "/ox [status|publish|fingerprint|fetch <jid>|keys|key <jid>|import <file> [jid]|import --secret [--force] <file>|export [jid] <file>|export --self|--secret <file>|trust <jid>|forget <jid>|encrypt <off|auto|always> [jid]|republish <jid>|help]",
        about: "OX (XEP-0373) keys & encryption mode",
        requires_args: false,
    },
    CommandHelp {
        name: "clear",
        usage: "/clear",
        about: "clear buffer",
        requires_args: false,
    },
    CommandHelp {
        name: "copy",
        usage: "/copy",
        about: "enter copy mode to select and copy messages",
        requires_args: false,
    },
    CommandHelp {
        name: "close",
        usage: "/close",
        about: "close current buffer",
        requires_args: false,
    },
    CommandHelp {
        name: "open",
        usage: "/open <jid>",
        about: "open chat with contact (alias for /target)",
        requires_args: true,
    },
    CommandHelp {
        name: "roster",
        usage: "/roster <list|add|rename|move|remove|groups>",
        about: "roster: list, add/rename/move contacts, groups, remove",
        requires_args: false,
    },
    CommandHelp {
        name: "mam",
        usage: "/mam <history|more|fillgaps>",
        about: "MAM archive subcommands",
        requires_args: true,
    },
    CommandHelp {
        name: "ft",
        usage: "/ft <upload|ibb|s5b|s5b-proxy|status>",
        about: "file transfers: upload (XEP-0363), s5b (XEP-0065), ibb (XEP-0047), status",
        requires_args: true,
    },
    CommandHelp {
        name: "occupants",
        usage: "/occupants [room]",
        about: "show room occupants (another room by JID)",
        requires_args: false,
    },
    CommandHelp {
        name: "whois",
        usage: "/whois [jid]",
        about: "what is known about a contact: presence, status text, mood, devices (room: occupants, topic)",
        requires_args: false,
    },
    CommandHelp {
        name: "theme",
        usage: "/theme <name>",
        about: "switch color theme",
        requires_args: true,
    },
    CommandHelp {
        name: "lang",
        usage: "/lang [ru|en|zh|auto]",
        about: "show/set interface language",
        requires_args: false,
    },
    CommandHelp {
        name: "notify",
        usage: "/notify [on|off]",
        about: "toggle desktop notifications for messages while unfocused",
        requires_args: false,
    },
    CommandHelp {
        name: "config",
        usage: "/config [example]",
        about: "print/set config",
        requires_args: false,
    },
    CommandHelp {
        name: "quit",
        usage: "/quit",
        about: "exit",
        requires_args: false,
    },
    CommandHelp {
        name: "rawxml",
        usage: "/rawxml [on|off]",
        about: "log incoming stanzas as XML to the Debug tab",
        requires_args: false,
    },
    CommandHelp {
        name: "memory",
        usage: "/memory",
        about: "show memory usage of key collections",
        requires_args: false,
    },
    CommandHelp {
        name: "help",
        usage: "/help",
        about: "show this list",
        requires_args: false,
    },
];

/// Алиасы основных команд. Отдельного списка для них нигде нет: Tab берёт их
/// отсюда же, откуда и команды, а `/help` печатает строку алиасов, чтобы
/// алиас нельзя было узнать только из исходников.
pub const COMMAND_ALIASES: &[(&str, &str)] = &[
    ("h", "help"),
    ("q", "quit"),
    ("o", "open"),
    ("who", "occupants"),
];

/// Подкоманды `/muc`. Один список и для ветки, и для отказа с перечнем, и для
/// Tab-дополнения (`src/completion.rs`): второй перечень отдельно от ветки
/// неизбежно расходится с ней, а его читают человек, которому отказали, и
/// тест-сторож (`/help`-usage ↔ диспатчер).
pub const MUC_SUBCOMMANDS: &[&str] = &[
    "join",
    "leave",
    "nick",
    "topic",
    "occupants",
    "who",
    "bookmark",
    "bookmarks",
];

/// Подкоманды `/ft` — тот же порядок, что у `/muc`: один список для ветки,
/// отказа с перечнем и Tab-дополнения (`src/completion.rs`).
pub const FT_SUBCOMMANDS: &[&str] = &["upload", "ibb", "s5b", "s5b-proxy", "status"];

/// Прежние голые имена и их новые формы. Команд нет в корне: у них нет ни
/// ветки в диспатчере, ни строки в справочнике, ни места в Tab-дополнении.
/// Голый вызов обязан указывать новую форму, а не отвечать «Unknown» о
/// работе, которая за префиксом выполняется как раньше.
/// Каждая строка обязана лежать на одной строке файла: сторож
/// `test_the_help_and_tab_lists_cover_exactly_the_real_commands` парсит файл
/// построчно и принимает первую строку многострочного кортежа за ветку `match`.
const MOVED_COMMANDS: &[(&str, &str, &str)] = &[
    ("/upload", "/ft", "/ft upload <file> [--jid JID] [--mime MIME]"),
    ("/ibb", "/ft", "/ft ibb <file> [--jid JID]"),
    ("/ft-status", "/ft", "/ft status"),
    ("/remove", "/roster", "/roster remove <jid>"),
];

/// Подкоманды `/roster` — один список для ветки, отказа с перечнем,
/// Tab-дополнения (`src/completion.rs`) и строки аргументов в справочнике.
pub const ROSTER_SUBCOMMANDS: &[&str] =
    &["list", "add", "rename", "move", "remove", "groups"];

/// Команда из справочника, которую вызвали без обязательных аргументов: её
/// ветка отфильтрована guard'ом, так что в `_` она попала не потому, что её не
/// знают.
pub fn command_without_args(cmd: &str) -> Option<&'static CommandHelp> {
    let name = cmd.strip_prefix('/')?;
    COMMAND_HELP
        .iter()
        .find(|c| c.name == name && c.requires_args)
}

/// Двухходовое подтверждение разрушающего действия: первый вызов взводит слот
/// и отвечает `false`, второй вызов с тем же ключом снимает слот и отвечает
/// `true`. Общий для `/mam history --all` и `/roster remove` — одинаковое поведение
/// должно и называться одинаково, иначе команды начнут разъезжаться в том,
/// сколько раз их надо набрать.
fn confirm_twice<T: PartialEq + Clone>(slot: &mut Option<T>, key: T) -> bool {
    if *slot == Some(key.clone()) {
        *slot = None;
        true
    } else {
        *slot = Some(key);
        false
    }
}

/// Вердикт о размере файла для `/upload` — до того, как файл прочитан.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadSize {
    /// Читать и отправлять.
    Allow,
    /// Отказать, не читая ни байта. `limit` — что именно сработало,
    /// `component` — лимит компонента (его клиентом не поднять) или наш кап.
    Refuse { limit: u64, component: bool },
}

/// Решение по трём числам: размер файла, `max_file_size` компонента (None, если
/// тот его не объявил) и наш кап из `[account.upload].max_size` (0 — без капа).
pub fn upload_size_verdict(size: u64, component: Option<u64>, cap: u64) -> UploadSize {
    // Ноль у любой границы — «не объявлено», а не «нельзя ничего»: компонент
    // обязан сообщать max_file_size только если предел у него есть (§4).
    let cap = (cap > 0).then_some(cap);
    let declared = component.filter(|c| *c > 0);
    // Действует более тесный из двух. Ровно на границе виноваты мы: чужой предел
    // пользователь не поднимет, а называть в отказе ручку, которая ничего не
    // решает, хуже, чем называть ту, что действительно можно повернуть.
    let (limit, by_component) = match (declared, cap) {
        (Some(c), Some(k)) if c < k => (c, true),
        (Some(c), None) => (c, true),
        (_, Some(k)) => (k, false),
        (None, None) => return UploadSize::Allow,
    };
    if size > limit {
        UploadSize::Refuse {
            limit,
            component: by_component,
        }
    } else {
        UploadSize::Allow
    }
}

/// Размер для отказа: 52428800 → «50 MiB», 65536 → «64 KiB». Дробей нет: округлять
/// вниз в строке отказа значит соврать про размер, а предел человек ставит круглым
/// числом — спор из-за хвоста после запятой только мешает читать.
fn human_size(bytes: u64) -> String {
    if bytes >= 1_048_576 && bytes.is_multiple_of(1_048_576) {
        format!("{} MiB", bytes / 1_048_576)
    } else if bytes >= 1024 && bytes.is_multiple_of(1024) {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Потолок файла ключа для `/ox import`: публичный ключ OpenPGP весит единицы
/// кибибайт, а в эту строку человек по ошибке скормит дамп базы — читать
/// гигабайт в память ленты нельзя.
const MAX_OX_KEY_FILE: u64 = 1024 * 1024;

/// Что попросили у `/ox`. Разбор — чистая функция ([`parse_ox_sub`]): лента в
/// юните не нужна, а текст отказа формулируется один раз и тут же проверяется.
#[derive(Debug, PartialEq, Eq)]
enum OxSub {
    /// `/ox`, `/ox status`
    Status,
    /// `/ox publish`
    Publish,
    /// `/ox fingerprint`
    Fingerprint,
    /// `/ox keys`
    Keys,
    /// `/ox help`
    Help,
    /// `/ox fetch <jid>`
    Fetch(Jid),
    /// `/ox key <jid>`
    Key(Jid),
    /// `/ox import <файл> [jid]`
    Import { path: String, to: Option<Jid> },
    /// `/ox import --secret [--force] <файл>` — поставить свой секретный ключ
    ImportSelfSecret { path: String, force: bool },
    /// `/ox export [jid] <файл>`
    Export { path: String, to: Option<Jid> },
    /// `/ox export --self|--secret <файл>` — свой ключ (публичный или секретный)
    ExportSelf { path: String, secret: bool },
    /// `/ox trust <jid>`
    Trust(Jid),
    /// `/ox forget <jid>`
    Forget(Jid),
    /// `/ox republish <jid>`
    Republish(Jid),
    /// `/ox encrypt <off|auto|always> [jid]` и `/ox encrypt reset <jid>`;
    /// `mode: None, contact: None` — «покажи текущие режимы».
    Encrypt { mode: Option<crate::config::OxEncryptMode>, contact: Option<Jid>, reset: bool },
    /// Не разобрали: строка уже готова в ленту.
    Bad(String),
}

/// Один обязательный JID и ничего после него. Ошибка — готовая строка в ленту.
fn ox_only_jid(rest: &mut std::slice::Iter<'_, String>, usage: &str) -> Result<Jid, String> {
    use std::str::FromStr;
    let raw = rest
        .next()
        .map(String::as_str)
        .ok_or_else(|| format!("ℹ нужен адрес: {usage}"))?;
    let jid = Jid::from_str(raw).map_err(|e| format!("ℹ «{raw}» не JID: {e}"))?;
    if let Some(extra) = rest.next() {
        return Err(format!("ℹ лишний аргумент «{extra}»: {usage}"));
    }
    Ok(jid)
}

/// Разбирает хвост `/ox` — всё, что человек написал после команды.
fn parse_ox_sub(args: &str) -> OxSub {
    use crate::config::OxEncryptMode;
    use std::str::FromStr;
    // Токенизатор общий с `/upload`: путь в кавычках с пробелом — один
    // аргумент, а не два. `split_whitespace` на файле «my key.asc» выдал бы
    // два несуществующих.
    let words = crate::cmdline::split_shell_words(args);
    let mut rest = words.iter();
    let Some(head) = rest.next() else {
        return OxSub::Status;
    };
    match head.to_ascii_lowercase().as_str() {
        "status" => OxSub::Status,
        "publish" => OxSub::Publish,
        "fingerprint" => OxSub::Fingerprint,
        "keys" => OxSub::Keys,
        "help" | "--help" | "-h" => OxSub::Help,
        "fetch" => match ox_only_jid(&mut rest, "/ox fetch <jid>") {
            Ok(jid) => OxSub::Fetch(jid),
            Err(e) => OxSub::Bad(e),
        },
        "key" => match ox_only_jid(&mut rest, "/ox key <jid>") {
            Ok(jid) => OxSub::Key(jid),
            Err(e) => OxSub::Bad(e),
        },
        "trust" => match ox_only_jid(&mut rest, "/ox trust <jid>") {
            Ok(jid) => OxSub::Trust(jid),
            Err(e) => OxSub::Bad(e),
        },
        "forget" => match ox_only_jid(&mut rest, "/ox forget <jid>") {
            Ok(jid) => OxSub::Forget(jid),
            Err(e) => OxSub::Bad(e),
        },
        "republish" => match ox_only_jid(&mut rest, "/ox republish <jid>") {
            Ok(jid) => OxSub::Republish(jid),
            Err(e) => OxSub::Bad(e),
        },
        // Файл всегда последний: `/ox import alice.asc alice@x.org` и
        // `/ox export alice@x.org alice.asc` читаются одинаково — адрес стоит
        // ближе к той части, которой его зовут, а путь заканчивает строку.
        // Флаги (`--secret`, `--self`, `--force`) разбираются до позиционных:
        // человек ставит их то там, то тут, и разбор не должен этого придираться.
        "import" => {
            let usage = "/ox import <файл> [jid] | /ox import --secret [--force] <файл>";
            let mut secret = false;
            let mut force = false;
            let mut pos: Vec<&String> = Vec::new();
            for w in rest.by_ref() {
                match w.as_str() {
                    "--secret" => secret = true,
                    "--force" => force = true,
                    other if other.starts_with("--") => {
                        return OxSub::Bad(format!("ℹ не знаю флага «{other}»: {usage}"))
                    }
                    _ => pos.push(w),
                }
            }
            if secret {
                if pos.len() != 1 {
                    return OxSub::Bad(format!("ℹ с --secret нужен ровно один файл: {usage}"));
                }
                return OxSub::ImportSelfSecret {
                    path: crate::expand_tilde(pos[0]),
                    force,
                };
            }
            if force {
                return OxSub::Bad(format!("ℹ --force имеет смысл только с --secret: {usage}"));
            }
            let Some(path) = pos.first() else {
                return OxSub::Bad(format!("ℹ нужен файл: {usage}"));
            };
            let to = match pos.get(1) {
                None => None,
                Some(raw) => match Jid::from_str(raw) {
                    Ok(jid) => Some(jid),
                    Err(e) => return OxSub::Bad(format!("ℹ «{raw}» не JID: {e}")),
                },
            };
            if let Some(extra) = pos.get(2) {
                return OxSub::Bad(format!("ℹ лишний аргумент «{extra}»: {usage}"));
            }
            OxSub::Import { path: crate::expand_tilde(path), to }
        }
        "export" => {
            let usage = "/ox export [jid] <файл> | /ox export --self|--secret <файл>";
            let mut secret = false;
            let mut me = false;
            let mut pos: Vec<&String> = Vec::new();
            for w in rest.by_ref() {
                match w.as_str() {
                    "--secret" => secret = true,
                    "--self" => me = true,
                    other if other.starts_with("--") => {
                        return OxSub::Bad(format!("ℹ не знаю флага «{other}»: {usage}"))
                    }
                    _ => pos.push(w),
                }
            }
            if secret || me {
                if pos.len() != 1 {
                    return OxSub::Bad(format!(
                        "ℹ своего ключа адресом не зовут — нужен ровно один файл: {usage}"
                    ));
                }
                return OxSub::ExportSelf {
                    path: crate::expand_tilde(pos[0]),
                    secret,
                };
            }
            let Some(first) = pos.first() else {
                return OxSub::Bad(format!("ℹ нужен файл: {usage}"));
            };
            let (to, path) = match pos.get(1) {
                None => (None, first),
                Some(path) => match Jid::from_str(first) {
                    Ok(jid) => (Some(jid), path),
                    Err(e) => return OxSub::Bad(format!("ℹ «{first}» не JID: {e}")),
                },
            };
            if let Some(extra) = pos.get(2) {
                return OxSub::Bad(format!("ℹ лишний аргумент «{extra}»: {usage}"));
            }
            OxSub::Export { path: crate::expand_tilde(path), to }
        }
        "encrypt" => {
            let usage = "/ox encrypt <off|auto|always> [jid] | /ox encrypt reset <jid>";
            let Some(word) = rest.next() else {
                // Без аргументов — не ошибка, а «что сейчас включено».
                return OxSub::Encrypt { mode: None, contact: None, reset: false };
            };
            let mode = match word.to_ascii_lowercase().as_str() {
                "off" => Some(OxEncryptMode::Off),
                "auto" => Some(OxEncryptMode::Auto),
                "always" => Some(OxEncryptMode::Always),
                "reset" => {
                    return match ox_only_jid(&mut rest, "/ox encrypt reset <jid>") {
                        Ok(jid) => OxSub::Encrypt { mode: None, contact: Some(jid), reset: true },
                        Err(e) => OxSub::Bad(e),
                    }
                }
                other => {
                    return OxSub::Bad(format!("ℹ нет такого режима: «{other}». {usage}"))
                }
            };
            let contact = match rest.next() {
                None => None,
                Some(raw) => match Jid::from_str(raw) {
                    Ok(jid) => Some(jid),
                    Err(e) => return OxSub::Bad(format!("ℹ «{raw}» не JID: {e}")),
                },
            };
            if let Some(extra) = rest.next() {
                return OxSub::Bad(format!("ℹ лишний аргумент «{extra}»: {usage}"));
            }
            OxSub::Encrypt { mode, contact, reset: false }
        }
        other => OxSub::Bad(format!("ℹ не знаю подкоманды «{other}». Покажет /ox help")),
    }
}

/// Сколько полных суток ключу контакта — для `/ox keys`, где возраст важнее
/// точного времени: «ключу три недели» человек верит больше, чем `1699999999`.
fn ox_key_age(first_seen: u64, now: u64) -> String {
    let days = now.saturating_sub(first_seen) / 86_400;
    match days {
        0 => "сегодня".into(),
        1 => "1 день".into(),
        2..=4 => format!("{days} дня"),
        _ => format!("{days} дней"),
    }
}

/// Секунды с эпохи — возраст ключа для `/ox keys`, без `chrono` в зависимостях.
fn ox_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Строка контакта в `/ox keys` и `/ox status`: доверие, адрес, отпечаток,
/// источник ключа и его возраст. `⚠` означает подмену — новый ключ лежит на
/// диске, но шифровать на него не будем, пока человек не подтвердит.
fn ox_contact_row(contact: &crate::xmpp::ox::OxContact, now: u64) -> String {
    let trust = match (&contact.trust, &contact.pending) {
        (crate::xmpp::ox::OxTrust::Trusted, None) => "✔",
        _ => "⚠",
    };
    let pending = contact
        .pending
        .as_deref()
        .map(|fpr| format!(" → ждёт подтверждения …{fpr:.8}"))
        .unwrap_or_default();
    format!(
        "  {trust} {:<28} …{:.16}  {} · {}{pending}",
        contact.jid,
        contact.fingerprint,
        contact.mode,
        ox_key_age(contact.first_seen, now),
    )
}

/// Строки режима шифрования: аккаунтный плюс персональные исключения. Их просят
/// и `/ox status`, и `/ox encrypt` без аргументов. Исключения печатаем всегда
/// (пусть пустой список будет сказан вслух): «auto» без них читается как
/// «шифруется всем», а это не всегда правда.
fn ox_mode_lines(app: &App) -> Vec<String> {
    let mut lines = vec![format!("🔐 encrypt: {} (аккаунт)", app.ox_encrypt_mode)];
    let mut overrides: Vec<(&String, &String)> = app.ox_contact_modes.iter().collect();
    overrides.sort();
    for (bare, mode) in overrides {
        lines.push(format!("   {bare}: {mode}"));
    }
    if app.ox_contact_modes.is_empty() {
        lines.push("   персональных исключений нет".into());
    }
    lines
}

/// Armor сохранённого ключа по отпечатку. Читает файл хранилища напрямую:
/// `/ox key` и `/ox export` не требуют соединения и не поднимают менеджер —
/// да и не menеджером единым, у импортированного чужого ключа секретки у нас
/// нет и быть не может.
fn ox_read_key(account: &str, fingerprint: &str) -> Result<String, String> {
    let dir = crate::paths::openpgp_dir(account)
        .ok_or_else(|| "нет каталога конфигурации (XDG_CONFIG_HOME?)".to_string())?;
    let path = crate::xmpp::ox::contact_key_file(&dir, fingerprint)?;
    std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Чей это ключ: явно названный адрес, а если человек его опустил — текущий
/// чат. Молча брать первый попавшийся буфер нельзя: привязка «адрес → ключ»
/// неразрывна, и уехав не тому контакту, ключ пережил бы ошибку годами.
/// Комната — не адресат: шифрования MUC нет, и ключ комнаты ничего не значит.
fn ox_key_owner(app: &App, explicit: Option<Jid>) -> Option<Jid> {
    if explicit.is_some() {
        return explicit;
    }
    let target = app.current_target.as_deref()?;
    if app.jid_kind(target) != BufferKind::Chat {
        return None;
    }
    target.parse::<Jid>().ok()
}

/// `/ft upload <file> [--jid JID] [--mime MIME]` — файл на HTTP Upload
/// сервис (XEP-0363), а с `--jid` ещё и личное предложение контакта.
/// Когда-то это была ветка корневого диспатчера; тела переехали в функции,
/// а голые имена убраны из веток, справочника и Tab (см.
/// `MOVED_COMMANDS`) — иначе `/ft` звал бы их рекурсивно через
/// `handle_command` и проваливался бы в перехват уехавшей формы.
fn ft_upload_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let mut filepath = String::new();
    let mut target_jid: Option<String> = None;
    let mut mime_override: Option<String> = None;

    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "--jid" | "-j" => {
                i += 1;
                if i < tokens.len() {
                    target_jid = Some(tokens[i].clone());
                }
            }
            "--mime" | "-m" => {
                i += 1;
                if i < tokens.len() {
                    mime_override = Some(tokens[i].clone());
                }
            }
            token if filepath.is_empty() => {
                filepath = token.to_string();
            }
            _ => {}
        }
        i += 1;
    }

    if filepath.is_empty() {
        active_chat_log_mut(app)
            .push("Usage: /ft upload <file> [--jid JID] [--mime MIME]".into());
        return;
    }

    // `~` раскрываем до проверки: клиент читает аргументы сам, шелла
    // между нами нет, а `~/plot.png` — путь и из рук, и из пикера.
    let expanded = crate::expand_tilde(&filepath);
    let path = std::path::Path::new(&expanded);
    if !path.exists() {
        active_chat_log_mut(app).push(format!("⚠ File not found: {filepath}"));
        return;
    }
    if !path.is_file() {
        active_chat_log_mut(app).push(format!("⚠ Not a file: {filepath}"));
        return;
    }

    let file_size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) => {
            active_chat_log_mut(app).push(format!("⚠ Cannot read file metadata: {e}"));
            return;
        }
    };

    if file_size == 0 {
        active_chat_log_mut(app).push("⚠ Cannot upload an empty file.".into());
        return;
    }

    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();

    // Кап проверяется по метаданным и именно здесь: до `fs::read` файл —
    // только число в записи каталога. Проверка после чтения, как было
    // раньше, предупреждала о 50 MiB тогда, когда память уже занята, и
    // остановить заход не могла: слот запрошен, PUT отдан.
    if let UploadSize::Refuse { limit, component } =
        upload_size_verdict(file_size, app.upload_component_limit, app.upload_cap)
    {
        let whose = if component {
            "максимум компонента"
        } else {
            "[account.upload] max_size"
        };
        // Строка умещается в ширину панели (140 колонок на стенде):
        // перенос разорвал бы и её саму, и иглу сценария `П.13`.
        active_chat_log_mut(app).push(format!(
            "⚠ Файл {filename}: {} — больше предела {} ({whose}). В память не читаю.",
            human_size(file_size),
            human_size(limit),
        ));
        return;
    }

    let mime_type = match mime_override {
        Some(m) => m,
        None => {
            // Пытаемся угадать MIME по расширению
            mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string()
        }
    };

    // Определяем, кому отправить ссылку
    let peer: Option<xmpp_parsers::jid::Jid> = match target_jid {
        Some(j) => j.parse::<xmpp_parsers::jid::Jid>().ok(),
        None => app
            .current_target
            .clone()
            .and_then(|t| t.parse::<xmpp_parsers::jid::Jid>().ok()),
    };

    // Файл читает соединение, не GUI: цикл с отрисовкой не должен
    // вставать на считывании десятков MiB — у MAM-страниц эта болезнь
    // уже была (Ш23), теперь очередь файлов (Ш27). Сюда доехал только
    // путь; metadata GUI проверил выше, остальное решит читатель.
    let id = format!(
        "upload-{}",
        UPLOAD_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );

    let cmd = XmppCommand::FileTransfer(crate::xep_0363::FtCommand::RequestSlotPath {
        id: id.clone(),
        filename,
        file_size,
        mime_type,
        path: path.to_path_buf(),
        peer,
    });

    let _ = cmd_tx.send(cmd);
    active_chat_log_mut(app)
        .push(format!("→ Queued upload (id={id}) — file is read in the background"));
}

/// `/ft ibb <file> [--jid JID]` — файл inline через XEP-0047. Адресат по
/// умолчанию — открытый разговор; прежний порядок `<jid> <file>` принят и
/// здесь. Голос про голую ветку — в комментарии к [`ft_upload_command`].
fn ft_ibb_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    let mut jid_override: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "--jid" | "-j" => {
                i += 1;
                if i < tokens.len() {
                    jid_override = Some(tokens[i].clone());
                }
            }
            token => positional.push(token.to_string()),
        }
        i += 1;
    }

    let n = positional.len();
    let (target, filepath) = match (jid_override, n) {
        (j, 1) => (j, positional.remove(0)),
        // Два слова исторически значили `<jid> <file>`.
        (None, 2) => (positional.first().cloned(), positional.remove(1)),
        _ => {
            active_chat_log_mut(app).push(
                "Usage: /ft ibb <file> [--jid JID] (or /ft ibb <jid> <file>)".into(),
            );
            return;
        }
    };

    let jid = match target {
        Some(raw) => match raw.parse::<xmpp_parsers::jid::Jid>() {
            Ok(j) => j,
            Err(e) => {
                active_chat_log_mut(app).push(format!("⚠ Invalid JID '{raw}': {e}"));
                return;
            }
        },
        None => match app
            .current_target
            .as_ref()
            .and_then(|t| t.parse::<xmpp_parsers::jid::Jid>().ok())
        {
            Some(j) => j,
            None => {
                active_chat_log_mut(app).push(
                    "⚠ No conversation is open — pass a JID: /ft ibb <jid> <file> or /ft ibb <file> --jid JID"
                        .into(),
                );
                return;
            }
        },
    };

    let expanded = crate::expand_tilde(&filepath);
    let path = std::path::Path::new(&expanded);
    if !path.exists() {
        active_chat_log_mut(app).push(format!("⚠ File not found: {filepath}"));
        return;
    }
    if !path.is_file() {
        active_chat_log_mut(app).push(format!("⚠ Not a file: {filepath}"));
        return;
    }

    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();

    // Голый адресат уточняется до живого ресурса ([`App::transfer_target`]):
    // ejabberd bare-IQ на сессии не роутит вовсе. Метка — фактический адрес
    // оффера, не то, что человек набрал руками.
    let target = app.transfer_target(&jid);
    let peer_label = target.to_string();

    // Ни байта файла здесь: читает соединение (Ш27 — тот же класс,
    // что Ш23 для MAM-страниц). Включённость транспорта и кап по
    // размеру решит его сторона, до `<open/>`.
    let cmd = XmppCommand::FileTransfer(crate::xep_0363::FtCommand::IbbSendPath {
        peer: target,
        filename,
        path: path.to_path_buf(),
    });
    let _ = cmd_tx.send(cmd);
    active_chat_log_mut(app).push(format!("→ Starting IBB transfer to {peer_label}…"));
}

/// `/ft status` — журнал закачек этого сеанса. Голос про голую ветку — в
/// комментарии к [`ft_upload_command`].
fn ft_status_command(app: &mut App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    let cmd = XmppCommand::FileTransfer(crate::xep_0363::FtCommand::QueryStatus);
    let _ = cmd_tx.send(cmd);
    active_chat_log_mut(app).push("→ Querying file transfer status…".into());
}

/// `/ft s5b <file> [--jid JID]` (или `/ft s5b <jid> <file>`) — XEP-0065:
/// файл идёт через SOCKS5-прокси сервера, минуя и XMPP-стрим, и HTTP. Разбор
/// аргументов — один в один как `/ft ibb`; читает соединение, не GUI.
fn ft_s5b_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    let mut jid_override: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "--jid" | "-j" => {
                i += 1;
                if i < tokens.len() {
                    jid_override = Some(tokens[i].clone());
                }
            }
            token => positional.push(token.to_string()),
        }
        i += 1;
    }

    let n = positional.len();
    let (target, filepath) = match (jid_override, n) {
        (j, 1) => (j, positional.remove(0)),
        (None, 2) => (positional.first().cloned(), positional.remove(1)),
        _ => {
            active_chat_log_mut(app).push(
                "Usage: /ft s5b <file> [--jid JID] (or /ft s5b <jid> <file>)".into(),
            );
            return;
        }
    };

    let jid = match target {
        Some(raw) => match raw.parse::<xmpp_parsers::jid::Jid>() {
            Ok(j) => j,
            Err(e) => {
                active_chat_log_mut(app).push(format!("⚠ Invalid JID '{raw}': {e}"));
                return;
            }
        },
        None => match app
            .current_target
            .as_ref()
            .and_then(|t| t.parse::<xmpp_parsers::jid::Jid>().ok())
        {
            Some(j) => j,
            None => {
                active_chat_log_mut(app).push(
                    "⚠ No conversation is open — pass a JID: /ft s5b <jid> <file> or /ft s5b <file> --jid JID"
                        .into(),
                );
                return;
            }
        },
    };

    let expanded = crate::expand_tilde(&filepath);
    let path = std::path::Path::new(&expanded);
    if !path.exists() {
        active_chat_log_mut(app).push(format!("⚠ File not found: {filepath}"));
        return;
    }
    if !path.is_file() {
        active_chat_log_mut(app).push(format!("⚠ Not a file: {filepath}"));
        return;
    }

    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    // То же, что в `/ft ibb`: голый JID уточняется до живого ресурса —
    // XEP-0065 §2.3 мыслит оффер конкретному ресурсу, а ejabberd bare-IQ
    // на сессии не роутит вовсе.
    let target = app.transfer_target(&jid);
    let peer_label = target.to_string();

    let cmd = XmppCommand::FileTransfer(crate::xep_0363::FtCommand::S5bSendPath {
        peer: target,
        filename,
        path: path.to_path_buf(),
    });
    let _ = cmd_tx.send(cmd);
    active_chat_log_mut(app).push(format!("→ Starting SOCKS5 bytestream transfer to {peer_label}…"));
}

/// `/ft s5b-proxy [<jid>|auto]` — задать прокси вручную или вернуться к
/// автоматическому disco. RST-код: кривой JID ловится здесь, а не в петле.
fn ft_s5b_proxy_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let value = args.trim();
    if !value.is_empty()
        && !value.eq_ignore_ascii_case("auto")
        && value.parse::<xmpp_parsers::jid::Jid>().is_err()
    {
        active_chat_log_mut(app).push(format!("⚠ Invalid proxy JID '{value}'"));
        return;
    }
    let _ = cmd_tx.send(XmppCommand::S5bProxy(value.to_string()));
    if value.is_empty() {
        active_chat_log_mut(app).push("ℹ Current SOCKS5 proxy — see /ft status; set one with /ft s5b-proxy <jid>".into());
    } else if value.eq_ignore_ascii_case("auto") {
        active_chat_log_mut(app).push("→ SOCKS5 proxy: back to automatic discovery".into());
    } else {
        active_chat_log_mut(app).push(format!("→ SOCKS5 proxy pinned to {value}"));
    }
}

/// `/roster remove <jid>` — прежняя голая `/remove`: ростер + локальная
/// история, с окном подтверждения (П.7). Голос про голую ветку — в
/// комментарии к [`MOVED_COMMANDS`].
fn roster_remove_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let jid = match args.split_whitespace().next() {
        Some(j) if !j.is_empty() => j.trim().to_string(),
        _ => {
        // Без аргумента — удаляем текущий буфер
        match app.buffers.active().jid.clone() {
            Some(j) => j,
            None => {
                active_chat_log_mut(app)
                    .push("ℹ No JID for current buffer — cannot remove.".into());
                return;
            }
        }
        }
    };
    // Не даём удалить системные буферы без JID
    // (с JID они не будут найдены, так что до сюда не дойдут)
    if let Some(idx) = app.buffers.find_by_jid(&jid) {
        let kind = app.buffers.buffers[idx].kind;
        if matches!(
        kind,
        BufferKind::Status | BufferKind::Hotlist | BufferKind::Debug
        ) {
        active_chat_log_mut(app).push("ℹ Cannot remove system buffer.".into());
        return;
        }
    }
    // Невалидный адрес отказывает до всяких побочных действий: раньше
    // лента успевала закрыться, и только потом выяснялось, что отправлять
    // нечего. Окно подтверждения такой адрес взвести не должен —
    // подтверждать нечего, а слот остался бы занят.
    let Ok(j) = jid.parse::<Jid>() else {
        active_chat_log_mut(app).push(format!("ℹ Invalid JID: '{jid}'"));
        return;
    };
    // П.7: удаление необратимо — по ответу сервера идёт
    // `history.delete_thread`, и лента контакта исчезает вместе с
    // попаданиями в локальном поиске. Первый вызов только говорит, что
    // горит; ключ сверки — bare jid, чтобы `Alice@t.org/Mobile` и
    // `alice@t.org` были одним контактом, а два разных — не подтвердили
    // друг друга. Спрашиваем только про тех, кто лежит в ростере: у них
    // рвётся связка «контакт + история». Адреса в ростере нет — из списка
    // удалять нечего, и окно подтверждения лишь тормозило бы уборку
    // вкладки; такой адрес действует сразу (окно при этом не взводится).
    if app.roster.contains_key(&roster_key(&j.to_bare().to_string()))
        && !confirm_twice(&mut app.pending_removal, j.to_bare().to_string())
    {
        active_chat_log_mut(app).push(format!(
        "⚠ /roster remove {jid} — контакт уйдёт из ростера, а с ним вся его локальная \
         история, включая поиск. Отменить это нельзя."
        ));
        active_chat_log_mut(app).push(
        "  Серверный архив не тронут: /mam history вернёт текст, если передумаешь."
            .into(),
        );
        active_chat_log_mut(app)
        .push(format!("  Для подтверждения введите /roster remove {jid} ещё раз."));
        return;
    }
    // Закрываем буфер, если он открыт
    if let Some(idx) = app.buffers.find_by_jid(&jid) {
        let kind = app.buffers.buffers.get(idx).map(|b| b.kind);
        let is_muc = kind == Some(BufferKind::Muc);
        app.close_buffer(idx);
        if is_muc {
        let _ = cmd_tx.send(XmppCommand::LeaveRoom { room: jid.clone() });
        }
    }
    // Удаляем из ростера
    let _ = cmd_tx.send(XmppCommand::RosterRemove { jid: j });
    active_chat_log_mut(app).push(format!("→ Removing {jid} from roster and history…"));
}

/// `/roster add <jid> [имя] [--group G]...` — запись в ростер + подписка.
/// Подписку сервер заводит тем же IQ (RFC 6121 §2.3.3: `ask='subscribe'`),
/// отдельный presence не шлём: два станза-хода на одну работу — это окно,
/// между которым ростер уже успел прилететь пушем, а подписка ещё нет.
fn roster_add_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    if tokens.is_empty() {
        active_chat_log_mut(app)
            .push("Usage: /roster add <jid> [name] [--group GROUP]".into());
        return;
    }
    let jid = tokens[0].clone();
    let mut groups: Vec<String> = Vec::new();
    let mut name_parts: Vec<String> = Vec::new();
    let mut i = 1;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "--group" | "-g" => {
                i += 1;
                if i < tokens.len() {
                    groups.push(tokens[i].clone());
                }
            }
            other => name_parts.push(other.to_string()),
        }
        i += 1;
    }
    let Ok(parsed) = jid.parse::<Jid>() else {
        active_chat_log_mut(app).push(format!("ℹ Invalid JID: '{jid}'"));
        return;
    };
    let bare = roster_key(&parsed.to_bare().to_string());
    if app.roster.contains_key(&bare) {
        active_chat_log_mut(app).push(format!(
            "ℹ {jid} уже в ростере — имя меняет /roster rename, группу — /roster move"
        ));
        return;
    }
    let name = if name_parts.is_empty() {
        None
    } else {
        Some(name_parts.join(" "))
    };
    let target = parsed.to_bare().to_string();
    let _ = cmd_tx.send(XmppCommand::RosterSet {
        jid: target.clone(),
        name: name.clone(),
        groups,
        subscribe: true,
    });
    let name_label = name.map(|n| format!(" as “{n}”")).unwrap_or_default();
    active_chat_log_mut(app)
        .push(format!("→ Adding {target} to roster (subscribe){name_label}…"));
}

/// `/roster rename <jid> <новое имя...>` — меняет roster-name, группы
/// сохраняем явно: IQ `set` заменяет запись целиком, и молча отправленный
/// пустой список групп съедал бы их на сервере.
fn roster_rename_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    let Some(jid_token) = tokens.first() else {
        active_chat_log_mut(app).push("Usage: /roster rename <jid> <name>".into());
        return;
    };
    let name_parts = tokens[1..].to_vec();
    if name_parts.is_empty() {
        active_chat_log_mut(app).push("Usage: /roster rename <jid> <name>".into());
        return;
    }
    let Ok(parsed) = jid_token.parse::<Jid>() else {
        active_chat_log_mut(app).push(format!("ℹ Invalid JID: '{jid_token}'"));
        return;
    };
    let target = parsed.to_bare().to_string();
    let Some(entry) = app.roster.get(&roster_key(&target)).cloned() else {
        active_chat_log_mut(app).push(format!(
            "ℹ {target} нет в ростере — переименовывать нечего; добавить: /roster add"
        ));
        return;
    };
    let name = name_parts.join(" ");
    let _ = cmd_tx.send(XmppCommand::RosterSet {
        jid: target.clone(),
        name: Some(name.clone()),
        groups: entry.groups.clone(),
        subscribe: false,
    });
    active_chat_log_mut(app)
        .push(format!("→ Renaming {target} to “{name}”…"));
}

/// `/roster move <jid> <группа>...` — запись получает ровно названные
/// группы: «переезд» означает, что старых не остаётся. Несколько групп
/// одним `set` — чтобы перевод в два хода не показывал серверу ростер
/// без единой группы в промежутке.
fn roster_move_command(
    args: &str,
    app: &mut App,
    cmd_tx: &mpsc::UnboundedSender<XmppCommand>,
) {
    let tokens: Vec<String> = crate::cmdline::split_shell_words(args);
    let Some(jid_token) = tokens.first() else {
        active_chat_log_mut(app)
            .push("Usage: /roster move <jid> <group> [group...]".into());
        return;
    };
    let groups: Vec<String> = tokens[1..].to_vec();
    if groups.is_empty() {
        active_chat_log_mut(app)
            .push("Usage: /roster move <jid> <group> [group...]".into());
        return;
    }
    let Ok(parsed) = jid_token.parse::<Jid>() else {
        active_chat_log_mut(app).push(format!("ℹ Invalid JID: '{jid_token}'"));
        return;
    };
    let target = parsed.to_bare().to_string();
    let Some(entry) = app.roster.get(&roster_key(&target)).cloned() else {
        active_chat_log_mut(app).push(format!(
            "ℹ {target} нет в ростере — переводить нечего; добавить: /roster add"
        ));
        return;
    };
    let _ = cmd_tx.send(XmppCommand::RosterSet {
        jid: target.clone(),
        name: entry.roster_name.clone(),
        groups: groups.clone(),
        subscribe: false,
    });
    active_chat_log_mut(app).push(format!(
        "→ Moving {target} to group{} “{}”…",
        if groups.len() > 1 { "s" } else { "" },
        groups.join(", ")
    ));
}

/// `/roster list` — ростер текстом: панель узкая, группы в ней влезают не
/// все, а перед удалением хочется увидеть запись целиком. Только локальное
/// состояние: серверный список приходит на коннекте и пушами.
fn roster_list_command(app: &mut App) {
    let mut lines: Vec<String> = Vec::new();
    let mut entries: Vec<&crate::app::RosterEntry> = app.roster.values().collect();
    entries.sort_by(|a, b| a.jid.cmp(&b.jid));
    lines.push(format!("── Roster ({} entries) ──", entries.len()));
    if entries.is_empty() {
        lines.push("  пусто".into());
    }
    for entry in entries {
        let name = entry
            .roster_name
            .as_deref()
            .map(|n| format!(" — {n}"))
            .unwrap_or_default();
        let groups = if entry.groups.is_empty() {
            String::new()
        } else {
            format!(" [{}]", entry.groups.join(", "))
        };
        lines.push(format!(
            "  {} {}{}{}",
            crate::app::presence_icon(entry.presence),
            entry.jid,
            name,
            groups
        ));
    }
    let log = active_chat_log_mut(app);
    for line in lines {
        log.push(line);
    }
}

/// `/roster groups` — группы с числом контактов: «сколько их вообще и где
/// кто» перед `/roster move`.
fn roster_groups_command(app: &mut App) {
    let mut counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut ungrouped = 0usize;
    for entry in app.roster.values() {
        if entry.groups.is_empty() {
            ungrouped += 1;
        }
        for group in &entry.groups {
            *counts.entry(group.clone()).or_insert(0) += 1;
        }
    }
    let mut lines: Vec<String> =
        vec![format!("── Roster groups ({}) ──", counts.len())];
    for (group, count) in &counts {
        lines.push(format!("  {group} — {count}"));
    }
    if ungrouped > 0 {
        lines.push(format!("  (без группы — {ungrouped})"));
    }
    let log = active_chat_log_mut(app);
    for line in lines {
        log.push(line);
    }
}

pub fn handle_command(input: &str, app: &mut App, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
    let parts: Vec<&str> = input.splitn(2, ' ').collect();
    let cmd = parts[0].to_lowercase();
    let args = parts.get(1).copied().unwrap_or("");

    // Окно подтверждения `/roster remove` живёт ровно одну команду: любая
    // другая (`/help`, `/status`, …) снимает намерение. Иначе взведённый флаг
    // пережил бы несколько экранов ленты и сработал от клика, сделанного
    // полчаса назад.
    let confirming_removal =
        cmd == "/roster" && args.split_whitespace().next() == Some("remove");
    if !confirming_removal {
        app.pending_removal = None;
    }

    // Операции живут только под своими префиксами. Голые `/upload`, `/ibb`,
    // `/ft-status` и `/remove` — не неизвестные команды (ветки убраны
    // осознанно), а устаревшая форма: дешевле указать новую строку, чем
    // оставить «Unknown» про работу, которая за префиксом делает ровно то же.
    if let Some((_, dest, usage)) = MOVED_COMMANDS.iter().find(|(old, _, _)| *old == cmd) {
        active_chat_log_mut(app).push(format!("ℹ {cmd} moved under {dest} — use: {usage}"));
        return;
    }

    match cmd.as_str() {
        "/quit" | "/q" => {
            let _ = cmd_tx.send(XmppCommand::Disconnect);
            // Только просьба выйти: `process::exit` минует `TerminalGuard`
            // (ни `restore`, ни `Drop` не идут) — терминал остаётся в raw mode и
            // alternate screen, а шелл после клиента inherits подавленное эхо.
            app.quit_requested = true;
        }
        // /say — ровно то же, что Enter с непустым current_target: одна дорога,
        // чтобы ветки не разъезжались в обработке ошибок отправки.
        "/say" if !args.is_empty() => send_chat(args.to_string(), app, cmd_tx),
        "/msg" => {
            let parts: Vec<&str> = args.splitn(2, ' ').collect();
            if parts.len() == 2 {
                let jid = parts[0].to_string();
                let body = parts[1].to_string();
                // Адрес меняем только если он валиден: иначе одна опечатка в JID
                // перенацеливает и все последующие сообщения (`/say`, Enter).
                if send_to_target(app, cmd_tx, &jid, body) {
                    // Станция ушла адресу с ресурсом, а целью остаётся
                    // контакт: `current_target` сверяется с `Buffer::jid` и
                    // `RosterEntry::jid`, а те всегда голые и в нижнем
                    // регистре (`canonical_bare_jid`).
                    app.current_target = canonical_bare_jid(&jid).ok();
                }
            } else {
                active_chat_log_mut(app).push("Usage: /msg <jid> <text>".into());
            }
        }
        "/target" if !args.is_empty() => {
            // Адрес проверяется здесь, а не в момент отправки: команда успевала
            // завести буфер и отрапортовать об успехе, а отказывало следующее
            // сообщение — уже с мусорным адресатом в `current_target`.
            match canonical_bare_jid(args) {
                Err(reason) => active_chat_log_mut(app).push(format!(
                    "⚠ '{args}' is not a JID ({reason}) — target unchanged"
                )),
                Ok(peer) => {
                    // Переключиться на буфер с указанным JID или создать новый.
                    // Ключ — канонический адрес: события `xmpp.rs` ключуются
                    // `from.to_bare()`, так что по напечатанной строке вкладка
                    // не увидела бы ни входящих, ни собственного эха.
                    // `open_stranger_chat` снимает адрес с списка незнакомцев:
                    // человек назвал его сам, прятать его реплики больше не за что.
                    app.open_stranger_chat(&peer);
                    active_chat_log_mut(app).push(format!("→ Target set to {peer}"));
                }
            }
        }
        "/open" | "/o" if !args.is_empty() => {
            // /open — то же, что /target: открывает/создаёт буфер для JID
            match canonical_bare_jid(args) {
                Err(reason) => active_chat_log_mut(app).push(format!(
                    "⚠ '{args}' is not a JID ({reason}) — cannot open chat"
                )),
                Ok(peer) => {
                    app.open_stranger_chat(&peer);
                    active_chat_log_mut(app).push(format!("→ Opened chat with {peer}"));
                }
            }
        }
        "/join" if !args.is_empty() => {
            let parts: Vec<&str> = args.splitn(2, ' ').collect();
            let room = parts[0];
            let nick: Option<&str> = parts.get(1).copied();
            // Комнату называет парсер, а не человек: по напечатанному ключу
            // вкладка и список участников разошлись бы с ключом события.
            let (room, rejection) = match canonical_bare_jid(room) {
                Ok(room) => (room, None),
                Err(reason) => (room.to_string(), Some(reason)),
            };
            // Проверяем ровно то, о чём можем судить: с названным ником —
            // полный MUC-JID (иначе вкладка и «→ Joining» были бы нарисованы
            // при неверном нике), без ника — только комнату. Ник по умолчанию
            // разрешает соединение: `[account] nick` TUI не виден.
            let rejection = rejection.or_else(|| {
                nick.map(|n| format!("{room}/{n}"))
                    .and_then(|t| jid_rejection(&t))
            });
            match rejection {
                Some(reason) => {
                    active_chat_log_mut(app).push(format!("⚠ Cannot join '{room}' ({reason})"))
                }
                None => {
                    let _ = cmd_tx.send(XmppCommand::JoinRoom {
                        room: room.clone(),
                        nick: nick.map(str::to_string),
                    });
                    // Создаём/переключаемся на буфер комнаты
                    let idx = app.buffers.get_or_create_muc(&room);
                    app.activate_buffer(idx);
                    match nick {
                        Some(n) => {
                            active_chat_log_mut(app).push(format!("→ Joining {room} as {n}"))
                        }
                        None => active_chat_log_mut(app).push(format!("→ Joining {room}")),
                    }
                }
            }
        }
        "/leave" if args.is_empty() => {
            // Без аргумента — выходим из текущей комнаты
            let (is_muc, room) = {
                let active = app.buffers.active();
                (active.kind == BufferKind::Muc, active.jid.clone())
            };
            if let Some(room) = room.filter(|_| is_muc) {
                let _ = cmd_tx.send(XmppCommand::LeaveRoom { room: room.clone() });
                app.room_occupants.remove(&room);
                // Тема — такая же карточка комнаты, что и состав: без её снятия
                // она осталась бы висеть в заголовке вкладки, из которой вышли.
                app.room_topics.remove(&room);
                active_chat_log_mut(app).push(format!("→ Leaving {room}"));
            } else {
                let cmd = command_without_args("/leave");
                let usage = cmd.map_or("/leave <room>", |c| c.usage);
                active_chat_log_mut(app).push(format!("Usage: {usage}"));
            }
        }
        "/leave" if !args.is_empty() => {
            match canonical_bare_jid(args) {
                Err(reason) => active_chat_log_mut(app)
                    .push(format!("⚠ Cannot leave '{args}' ({reason}) — not a JID")),
                Ok(room) => {
                    let _ = cmd_tx.send(XmppCommand::LeaveRoom { room: room.clone() });
                    // Список участников больше не актуален: из комнаты вышли, её
                    // вещание перестали получать. Ключ — канонический JID, тот
                    // же, что у `/join` и у событий комнаты: по напечатанной
                    // строке `/leave ROOM@conf.test` записи не находил, и
                    // собранный в прошлый вход список переживал выход.
                    app.room_occupants.remove(&room);
                    app.room_topics.remove(&room);
                    active_chat_log_mut(app).push(format!("→ Leaving {room}"));
                }
            }
        }
        "/muc" => {
            // Комнатные команды собраны под один префикс по образцу `/mam`.
            // Своей реализации у них нет и быть не должно: префикс делегирует
            // тем же веткам, что и голое написание, иначе `/muc nick` и `/nick`
            // разошлись бы по поведению. Внутри комнаты голое написание остаётся
            // основным (`/nick`, `/topic`, `/occupants` работают без префикса),
            // префикс нужен, когда команду адресуют конкретной комнате.
            let sub = args.trim();
            if sub.is_empty() {
                let cmd = command_without_args("/muc");
                let usage = cmd.map_or("/muc <subcommand>", |c| c.usage);
                active_chat_log_mut(app).push(format!("ℹ Usage: {usage}"));
                return;
            }
            let (sub_cmd, sub_args) = match sub.split_once(' ') {
                Some((c, rest)) => (c, rest.trim()),
                None => (sub, ""),
            };
            if MUC_SUBCOMMANDS.contains(&sub_cmd) {
                // `sub_args` тримается: вызванная ветка режет аргументы по
                // первому пробелу, и `/muc  join  room@conf` без нормализации
                // отдала бы ей пустую комнату (`/join  room@conf`).
                handle_command(&format!("/{sub_cmd} {sub_args}"), app, cmd_tx);
            } else {
                active_chat_log_mut(app).push(format!(
                    "ℹ Unknown MUC subcommand '{sub_cmd}'. Use: {}",
                    MUC_SUBCOMMANDS.join(", ")
                ));
            }
        }
        "/search" => {
            if args.is_empty() {
                // Голый `/search` — не «неизвестная команда»: ветка есть,
                // а отрицание её печатало «Unknown: /search» о команде,
                // которая работает (тот же defect, что уже чинили у `/upload`).
                // Человек хотел синтаксис — ему синтаксис, а не отписка
                // «попробуй /help»: фильтров тут четыре, и угадать их нельзя.
                active_chat_log_mut(app).push(
                    "ℹ Usage: /search <words> [jid] [myself] [from:<jid>] \
                     [after:<date>] [before:<date>] — in a chat buffer searches \
                     that chat; see /help search"
                        .into(),
                );
                return;
            }
            // П.35: из буфера разговора ищем внутри него (см.
            // `App::scoped_search_query`). Скаупированная строка — и запрос на
            // провод, и ключ буфера: `SearchResult` роутится по точному запросу.
            let query = app.scoped_search_query(args);
            // `search_buffer_for` и чистит старый ответ, и заводит буфер: правило
            // живёт в одном месте, потому что результат может прийти и из сокета,
            // где этой ветки нет.
            let buf_idx = app.search_buffer_for(&query);
            app.activate_buffer(buf_idx);
            app.buffers
                .push_message(buf_idx, format!("🔍 Searching for '{query}'..."));
            // Ветка `Search` у движка живёт внутри цикла соединения, а между
            // попытками переподключения канал команд не читается вовсе
            // (`xmpp/mod.rs`: backoff — это голый `sleep`). Без соединения
            // запрос лёг бы в очередь, и «Searching…» висело бы до коннекта —
            // хотя поиск ходит только в локальный SQLite. Пока сети нет,
            // отвечаем сами из той же БД (тот же `search_items`, тот же кеш);
            // в очередь при этом не лезем: на восстановлении соединения тот же
            // запрос выложил бы второй ответ поверх первого.
            match app.history.clone() {
                Some(history) if !app.connected => {
                    let items = crate::xmpp::search_items(&history, &query);
                    // 0 — Status-буфер, он всегда первый (см. `handle_xmpp_event`).
                    app.render_search_results(0, Some(query), items, vec![]);
                }
                _ => {
                    let _ = cmd_tx.send(XmppCommand::Search { query });
                }
            }
        }
        "/mam" => {
            // Подкоманды управления MAM-архивом.
            let sub = args.trim();
            if sub.is_empty() {
                active_chat_log_mut(app)
                    .push("ℹ Usage: /mam <history|more|fillgaps> [jid] [--force]".into());
                return;
            }
            let sub_parts: Vec<&str> = sub.splitn(2, ' ').collect();
            let sub_cmd = sub_parts[0];
            let sub_args_raw = sub_parts.get(1).copied().unwrap_or("");
            // Флаг `--force` относится к подкоманде, а не к цели, и может стоя́ть
            // с любой стороны от адреса: `/mam fillgaps dev --force` и
            // `/mam fillgaps --force dev` — одна команда. Разбор — обычный
            // whitespace: флаги путь не содержат, а путь с пробелами к `/mam`
            // и так не приезжает (в отличие от `/upload`, см. `crate::cmdline`).
            let mut force = false;
            let mut rest: Vec<&str> = Vec::new();
            for token in sub_args_raw.split_whitespace() {
                if token == "--force" || token == "-f" {
                    force = true;
                } else {
                    rest.push(token);
                }
            }
            let sub_args = rest.join(" ");
            let sub_args = sub_args.as_str();
            match sub_cmd {
                "history" => {
                    // /mam history [jid|N|--all] — показать/синхронизировать историю
                    let active_jid = app.buffers.active().jid.clone();
                    if let Ok(n) = sub_args.parse::<usize>() {
                        let Some(ref jid) = active_jid else {
                            active_chat_log_mut(app)
                                .push("ℹ Нет адреса для показа истории (буфер без JID)".into());
                            return;
                        };
                        let (count, _newest_loaded) =
                            app.load_history_at_offset(jid, app.buffers.active, n, 0);
                        if count == 0 {
                            active_chat_log_mut(app)
                                .push(format!("ℹ Сообщений с {jid} в истории нет."));
                        } else {
                            active_chat_log_mut(app)
                                .push(format!("📜 Показано {count} сообщений из истории."));
                        }
                        return;
                    }

                    let full_sync = sub_args == "--all" || sub_args == "-a";
                    // `--all` — синоним глобального режима: цели берутся из
                    // контекста (специальная вкладка = все контакты и комнаты),
                    // а не из активной вкладки с адресом.
                    let arg = if full_sync { "" } else { sub_args };
                    let targets = if full_sync {
                        // `--all` выключает контекст вкладки: просим у всех.
                        app.update_jid_candidates();
                        crate::mam::mam_all_targets(&app.jid_candidates, &app.muc_candidates)
                    } else {
                        mam_scope_for(app, arg)
                    };
                    let targets = match targets {
                        Err(e) => {
                            active_chat_log_mut(app).push(e.message());
                            return;
                        }
                        Ok(scope) => scope.targets(),
                    };
                    if full_sync {
                        let buf_idx = app.buffers.active;
                        if !confirm_twice(&mut app.mam_sync_pending, buf_idx) {
                            // Первый запрос: предупреждение (слот уже взвёл
                            // `confirm_twice`), и ни одного запроса на проводе.
                            active_chat_log_mut(app).push(format!(
                                "⚠ Полная синхронизация архива: разговоров {targets_num} — это много сообщений и времени.",
                                targets_num = targets.len()
                            ));
                            active_chat_log_mut(app).push(
                                "  Для подтверждения введите /mam history --all ещё раз.".into(),
                            );
                            return;
                        }
                    }
                    // По одному запросу на цель — не «всем сразу без `with`».
                    let mut cleared = 0usize;
                    for jid in targets {
                        let groupchat = mam_archive_target_is_room(app, &jid);
                        if force {
                            // Команда ходит по всему архиву разговора, поэтому и
                            // метки снимаются все: иначе движок не выпустил бы
                            // покрытые сегменты, а флаг значил бы «ничего».
                            let key = jid.to_bare().to_string();
                            cleared += app.forget_mam_gaps(&key, 0, i64::MAX);
                        }
                        let wire_key = jid.to_bare().to_string();
                        let mut result = if full_sync {
                            app.mam_engine
                                .handle_command(MamUserCmd::SyncAll { jid, groupchat })
                        } else {
                            // Активная вкладка: просим от старейшей загруженной
                            // метки; названный адрес — от «сейчас».
                            let until = if sub_args.is_empty() {
                                mam_buffer_oldest(app, &jid, groupchat)
                            } else {
                                None
                            };
                            app.mam_engine
                                .handle_command(MamUserCmd::Latest { jid, until, groupchat })
                        };
                        mam_push_events(app, &result);
                        if !full_sync && !result.commands.is_empty() {
                            active_chat_log_mut(app).push("→ Запрашиваю архив…".into());
                        }
                        if !full_sync {
                            // Одна страница «до метки»: прежний многостраничный
                            // поход снимаем с провода до отправки страницы,
                            // иначе он продолжил бы качать по своему плану (П.20).
                            if let Some(cancel) = app.mam_break_walk(&wire_key) {
                                let _ = cmd_tx.send(cancel);
                            }
                        }
                        for cmd in app.mam_wire_commands(&mut result) {
                            let _ = cmd_tx.send(cmd);
                        }
                    }
                    if cleared > 0 {
                        active_chat_log_mut(app)
                            .push(format!("⟳ --force: снято меток пустоты: {cleared}."));
                    }
                    if full_sync {
                        active_chat_log_mut(app).push("⚠ Полная синхронизация архива запущена, это может занять время...".into());
                    }
                }
                "more" => {
                    // /mam more — подгрузка более старых сообщений: в кладке
                    // контакта — его локальная страница и его же `Older`, в
                    // служебной вкладке — то же по каждой цели (П.5). У цели
                    // без открытого разговора локальной истории нет, и
                    // подгружать там нечего.
                    let targets = match mam_scope_for(app, sub_args) {
                        Err(e) => {
                            active_chat_log_mut(app).push(e.message());
                            return;
                        }
                        Ok(scope) => scope.targets(),
                    };
                    const LIMIT: usize = 50;
                    let single = targets.len() == 1;
                    let mut no_local = 0usize;
                    let mut cleared = 0usize;
                    for to in targets {
                        let key = to.to_bare().to_string();
                        let Some(idx) = app
                            .buffers
                            .buffers
                            .iter()
                            .position(|b| {
                                b.jid
                                    .as_deref()
                                    .is_some_and(|j| crate::ui::same_conversation(j, &key))
                            })
                        else {
                            no_local += 1;
                            continue;
                        };
                        let (oldest, cursor) = {
                            let buf = &app.buffers.buffers[idx];
                            (buf.oldest_stamp, buf.archive_cursor)
                        };
                        let (loaded, _newest_loaded) =
                            app.load_archive_page(&key, idx, LIMIT, cursor);
                        if loaded >= LIMIT as u64 {
                            continue;
                        }
                        let Some(end) = oldest else {
                            if single {
                                active_chat_log_mut(app)
                                    .push("ℹ Архивные сообщения закончились.".into());
                            }
                            continue;
                        };
                        let groupchat = mam_archive_target_is_room(app, &to);
                        if force {
                            // Подгрузка листает архив вверх от самой старой
                            // метки, то есть всюду, где метки пустоты и живут.
                            cleared += app.forget_mam_gaps(&key, 0, i64::MAX);
                        }
                        let mut result = app.mam_engine.handle_command(MamUserCmd::Older {
                            jid: to,
                            from: end,
                            groupchat,
                        });
                        for event in &result.events {
                            if let MamEvent::Progress { message, .. }
                            | MamEvent::Complete { message, .. } = event
                            {
                                // Показываем статус, но для /mam more он уже
                                // выведен выше
                                if !message.ends_with('…') {
                                    active_chat_log_mut(app).push(message.clone());
                                }
                            }
                        }
                        if result.commands.is_empty() {
                            active_chat_log_mut(app)
                                .push("→ Запрашиваю архив сервера…".into());
                        }
                        // `Older` — одна страница: проводной автомат прежнего
                        // похода здесь лишний (П.20).
                        if let Some(cancel) = app.mam_break_walk(&key) {
                            let _ = cmd_tx.send(cancel);
                        }
                        for cmd in app.mam_wire_commands(&mut result) {
                            let _ = cmd_tx.send(cmd);
                        }
                    }
                    if cleared > 0 {
                        active_chat_log_mut(app)
                            .push(format!("⟳ --force: снято меток пустоты: {cleared}."));
                    }
                    if no_local > 0 {
                        active_chat_log_mut(app).push(format!(
                            "ℹ Разговоров без открытой вкладки: {no_local} — подгружать нечего."
                        ));
                    }
                }
                "fillgaps" => {
                    // /mam fillgaps — догрузка пробела через MamEngine. Цели
                    // берёт из контекста (П.5): в кладке контакта дыру ищем у
                    // него, в служебной вкладке — у всех контактов и комнат, и
                    // всегда по одному запросу на цель.
                    let targets = match mam_scope_for(app, sub_args) {
                        Err(e) => {
                            active_chat_log_mut(app).push(e.message());
                            return;
                        }
                        Ok(scope) => scope.targets(),
                    };
                    let now = time::OffsetDateTime::now_utc().unix_timestamp();
                    let single = targets.len() == 1;
                    let mut cleared = 0usize;
                    for to in targets {
                        let groupchat = mam_archive_target_is_room(app, &to);
                        let oldest = mam_buffer_oldest(app, &to, groupchat);
                        if force {
                            // Обход идёт сегментами по окну `[oldest, now]` —
                            // с него и снимаем; без верхней метки (буфера нет)
                            // переспрашивается весь архив, там и метки все.
                            let key = to.to_bare().to_string();
                            let (from, top) = match oldest {
                                Some(oldest_ts) => (oldest_ts, now),
                                None => (0, i64::MAX),
                            };
                            cleared += app.forget_mam_gaps(&key, from, top);
                        }
                        let mut result = match oldest {
                            Some(oldest_ts) => app
                                .mam_engine
                                .handle_command(MamUserCmd::FillGaps {
                                    jid: to,
                                    oldest: oldest_ts,
                                    now,
                                    groupchat,
                                }),
                            None => {
                                // Нет oldest_stamp (буфера нет или он пуст) —
                                // RSM <before/>
                                app.mam_engine.handle_command(MamUserCmd::FillGapsAll {
                                    jid: to,
                                    groupchat,
                                })
                            }
                        };
                        mam_push_events(app, &result);
                        // «Дыры нет» — только когда движок сам не сказал ничего:
                        // у него уже есть точный ответ («пустоту подтверждал»,
                        // «пробел не найден»), и врать сверху него нечем.
                        if result.commands.is_empty() && result.events.is_empty() {
                            active_chat_log_mut(app).push(if oldest.is_some() {
                                "ℹ Старшая метка >= сейчас — дыры нет.".into()
                            } else {
                                "→ Запрашиваю последние сообщения…".into()
                            });
                        } else if single && !result.commands.is_empty() {
                            active_chat_log_mut(app)
                                .push("→ Запрашиваю пропущенные сообщения…".into());
                        }
                        for cmd in app.mam_wire_commands(&mut result) {
                            let _ = cmd_tx.send(cmd);
                        }
                    }
                    if cleared > 0 {
                        active_chat_log_mut(app)
                            .push(format!("⟳ --force: снято меток пустоты: {cleared}."));
                    }
                }
                _ => {
                    active_chat_log_mut(app).push(
                        format!(
                            "ℹ Unknown MAM subcommand '{sub_cmd}'. Use: history, more, fillgaps"
                        ),
                    );
                }
            }
        }
        "/clear" => {
            // Строки, окно и счётчик непрочитанного — одно состояние: `Buffer::push`
            // считает всё, что пришло ниже окна, а при фокусе счётчик сбрасывается
            // только у неактивного буфера, так что активный звал бы на строки,
            // которых больше нет.
            app.buffers.active_mut().clear_lines();
        }
        "/copy" => {
            app.enter_copy_mode();
            active_chat_log_mut(app).push("📋 Copy mode: j/k=scroll, space=toggle, a=all, c=copy (fmt), p=copy (raw), Esc/q=exit".into());
        }
        "/close" => {
            let idx = app.buffers.active;
            let kind = app.buffers.buffers.get(idx).map(|b| b.kind);
            let is_muc = kind == Some(BufferKind::Muc);
            let room_jid = app.buffers.buffers.get(idx).and_then(|b| b.jid.clone());

            // Сбрасываем MAM-состояние для закрываемого JID, чтобы при
            // повторном открытии слался свежий Latest.
            if let Some(jid) = room_jid
                .clone()
                .or_else(|| app.buffers.buffers.get(idx).and_then(|b| b.jid.clone()))
            {
                app.mam_engine.clear_jid_state(&jid);
                // Буфер закрыт — проводной обход (П.20) должен быть снят тем же
                // движением, иначе он докачает архив разговора, который
                // человек только что убрал из окна.
                if app.mam_unwire(&jid) {
                    let _ = cmd_tx.send(XmppCommand::CancelMamWalk {
                        jid: jid
                            .parse::<Jid>()
                            .map(|j| j.to_bare().to_string())
                            .unwrap_or_else(|_| jid.clone()),
                    });
                }
            }

            if app.close_buffer(idx) {
                // Для MUC — шлём LeaveRoom на сервер. Карточки участников
                // снимаем здесь же: `/leave` их выбрасывает, а `/close` — нет,
                // и список переживал выход, чтобы при новом входе доползтись
                // старым.
                if is_muc {
                    if let Some(room) = room_jid {
                        app.room_occupants.remove(&room);
                        app.room_topics.remove(&room);
                        let _ = cmd_tx.send(XmppCommand::LeaveRoom { room });
                    }
                }
                // Отчёт — в Status. В «активный» буфер его писать нельзя: закрыт
                // как раз он, и активным стал сосед — ему бы и достался чужой
                // отчёт. Статус ищется по виду, а не по нулевому индексу:
                // `/close` сдвигает индексы всех вкладок правее себя.
                if let Some(status) = app
                    .buffers
                    .buffers
                    .iter()
                    .position(|b| b.kind == BufferKind::Status)
                {
                    app.buffers
                        .push_message(status, "← Buffer closed.".to_string());
                }
            } else {
                active_chat_log_mut(app).push("ℹ Cannot close this buffer (system buffer).".into());
            }
        }
        "/roster" => {
            let (sub_cmd, sub_args) = match args.split_once(' ') {
                Some((sub, rest)) => (sub.to_lowercase(), rest.trim()),
                None => (args.to_lowercase(), ""),
            };
            match sub_cmd.as_str() {
                "" | "list" => roster_list_command(app),
                "groups" => roster_groups_command(app),
                "add" => roster_add_command(sub_args, app, cmd_tx),
                "rename" => roster_rename_command(sub_args, app, cmd_tx),
                "move" => roster_move_command(sub_args, app, cmd_tx),
                "remove" => roster_remove_command(sub_args, app, cmd_tx),
                _ => {
                    active_chat_log_mut(app).push(format!(
                        "ℹ Unknown roster subcommand '{sub_cmd}'. Use: {}",
                        ROSTER_SUBCOMMANDS.join(", ")
                    ));
                }
            }
        }
        "/occupants" | "/who" => {
            // Комнату отличает от 1-на-1 чата тип буфера, а не наличие JID:
            // `jid` заполнен и у чатов — по нему `/occupants` врал в личном чате.
            // Аргумент называет другую комнату (тем же путём идёт
            // `/muc occupants <room>`): проигнорировать его и нарисовать состав
            // активной вкладки значило бы наврать про состав названной.
            let named = args.trim();
            let room = if named.is_empty() {
                let (kind, jid) = {
                    let active = app.buffers.active();
                    (active.kind, active.jid.clone())
                };
                if kind != BufferKind::Muc {
                    active_chat_log_mut(app).push("ℹ Not a MUC room — no occupants.".into());
                    return;
                }
                jid
            } else {
                match canonical_bare_jid(named) {
                    Err(reason) => {
                        active_chat_log_mut(app).push(format!(
                            "⚠ Cannot list occupants of '{named}' ({reason}) — not a JID"
                        ));
                        return;
                    }
                    Ok(room) => {
                        // Названный адрес вполне может оказаться личным чатом —
                        // участников нет у него в принципе, а не «пока нет».
                        if app
                            .buffers
                            .find_by_jid(&room)
                            .is_some_and(|idx| app.buffers.buffers[idx].kind != BufferKind::Muc)
                        {
                            active_chat_log_mut(app)
                                .push("ℹ Not a MUC room — no occupants.".into());
                            return;
                        }
                        Some(room)
                    }
                }
            };
            let mut occupants = room
                .as_ref()
                .and_then(|r| app.room_occupants.get(r))
                .cloned()
                .unwrap_or_default();
            if occupants.is_empty() {
                // «this room» указал бы на активную вкладку, а не на ту, о
                // которую споткнулись: названная комната называется в отказе.
                let subject = match (&room, named.is_empty()) {
                    (Some(room), false) => room.clone(),
                    _ => "this room".to_string(),
                };
                active_chat_log_mut(app)
                    .push(format!("ℹ No occupant info available for {subject}."));
            } else {
                // Порядок прихода presence'ей произволен — показываем по нику.
                occupants.sort_by_key(|o| o.nick.to_lowercase());
                let header = match (&room, named.is_empty()) {
                    (Some(room), false) => format!("👥 {} occupants of {room}:", occupants.len()),
                    _ => format!("👥 {} occupants:", occupants.len()),
                };
                active_chat_log_mut(app).push(header);
                for o in &occupants {
                    // `@affiliation` — постоянная связь с комнатой, role —
                    // текущая. `none` не печатаем: это то же самое, что ничего.
                    let mut tags: Vec<String> = Vec::new();
                    if let Some(ref a) = o.affiliation {
                        if a != "none" {
                            tags.push(format!("@{a}"));
                        }
                    }
                    if let Some(ref r) = o.role {
                        if r != "none" {
                            tags.push(r.clone());
                        }
                    }
                    // Доступность — словом протокола рядом с ролью: `dnd`
                    // читается, а `Dnd` из `Debug` перечисления — нет.
                    if let Some(ref s) = o.show {
                        tags.push(s.clone());
                    }
                    if let Some(ref j) = o.jid {
                        tags.push(j.clone());
                    }
                    let suffix = if tags.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", tags.join(", "))
                    };
                    active_chat_log_mut(app).push(format!("  • {}{}", o.nick, suffix));
                }
            }
        }
        "/whois" => {
            // Досье собирается только из того, что уже приехало само:
            // presence, PEP-настроение (XEP-0107), MUC-состав и тема. На провод
            // /whois не отправляет ни одной станции — vCard и disco здесь ни при
            // чём, поэтому команда отвечает мгновенно, работает без соединения и
            // не плодит трафик, о котором не просили. Чего в этой памяти нет,
            // то и печатается как «нет данных», а не как «человек молчит».
            let named = args.trim();
            let subject = if named.is_empty() {
                match app.buffers.active().jid.clone() {
                    Some(jid) => jid,
                    None => {
                        active_chat_log_mut(app)
                            .push("ℹ Nothing is open — /whois <jid>".into());
                        return;
                    }
                }
            } else {
                match canonical_bare_jid(named) {
                    Ok(jid) => jid,
                    Err(reason) => {
                        active_chat_log_mut(app).push(format!(
                            "⚠ Cannot look up '{named}' ({reason}) — not a JID"
                        ));
                        return;
                    }
                }
            };
            // Ответ собирается в вектор заранее: `active_chat_log_mut` одалживает
            // `app` надолго, а читать ростер и таблицы presence надо из него же.
            let kind = app.jid_kind(&subject);
            let ctx = app.context_of(&subject, kind);
            let mut lines: Vec<String> = Vec::new();
            if kind == BufferKind::Muc {
                lines.push(match ctx.occupants {
                    Some(n) => format!("🔎 {subject} — room, {n} occupant(s) known"),
                    None => format!("🔎 {subject} — room, no occupants seen yet"),
                });
                lines.push(format!(
                    "   topic: {}",
                    ctx.topic.unwrap_or_else(|| "none".into())
                ));
                lines.push(match (&ctx.my_nick, &ctx.my_role) {
                    (Some(nick), Some(role)) => format!("   you are: {nick} ({role})"),
                    (Some(nick), None) => format!("   you are: {nick}"),
                    _ => "   you are: not in the room".into(),
                });
                lines.push("ℹ /occupants lists the participants one by one".into());
            } else {
                let bare = crate::xmpp::util::bare_key(&subject);
                let entry = app.roster.get(&roster_key(&bare));
                let named_by = entry.and_then(|e| e.roster_name.clone());
                let availability = match ctx.presence {
                    Some(p) => presence_word(p).to_string(),
                    None => "no presence seen".to_string(),
                };
                lines.push(match named_by {
                    Some(name) => format!("🔎 {name} <{subject}> — {availability}"),
                    None => format!("🔎 {subject} — {availability}"),
                });
                lines.push(format!(
                    "   status: {}",
                    ctx.status.unwrap_or_else(|| "—".into())
                ));
                lines.push(format!(
                    "   mood: {}",
                    ctx.mood.unwrap_or_else(|| "—".into())
                ));
                let devices = app
                    .contact_resources
                    .get(&roster_key(&bare))
                    .cloned()
                    .unwrap_or_default();
                if devices.is_empty() {
                    lines.push("   devices: none seen (bare address only)".into());
                } else {
                    lines.push(format!("   devices: {}", devices.len()));
                    for d in &devices {
                        let text = d
                            .status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        lines.push(match text {
                            Some(s) => format!(
                                "     • {} — {} — {s}",
                                d.name,
                                presence_word(d.show)
                            ),
                            None => format!("     • {} — {}", d.name, presence_word(d.show)),
                        });
                    }
                }
                if let Some(valid) = app.ox_sig_status.get(&bare).copied() {
                    lines.push(format!(
                        "   last signature: {}",
                        if valid { "verified" } else { "INVALID" }
                    ));
                }
                if let Some((_, fpr)) = app
                    .ox_cached_keys
                    .iter()
                    .find(|(j, _)| crate::xmpp::util::bare_key(j) == bare)
                {
                    lines.push(format!("   openpgp key: {fpr}"));
                }
            }
            let log = active_chat_log_mut(app);
            for line in lines {
                log.push(line);
            }
        }
        "/theme" if !args.is_empty() => {
            match crate::theme::Theme::from_name(args) {
                Some(new_theme) => {
                    let theme_name = new_theme.name.to_string();
                    app.theme = new_theme;
                    // Высоты считались старой темой (стиль меняет перенос) —
                    // кэш высот аннулируется вместе с ней.
                    app.height_cache.borrow_mut().clear();
                    // Поле ввода красится напрямую, а не через виджет — обновляем вручную.
                    app.input
                        .set_style(Style::default().fg(app.theme.input_text));
                    active_chat_log_mut(app).push(format!("🎨 Theme switched to '{theme_name}'"));
                }
                None => {
                    let names: Vec<&str> = crate::theme::ThemeName::all()
                        .iter()
                        .map(|n| n.as_str())
                        .collect();
                    active_chat_log_mut(app).push(format!(
                        "Unknown theme '{}'. Available: {}",
                        args,
                        names.join(", ")
                    ));
                }
            }
        }
        "/lang" => {
            // Язык — состояние процесса, а не поле `App`: каталог читают и
            // модули за пределами TUI. Конфиг команда не переписывает: после
            // перезапуска действует `[ui] language`, и человек, ожидавший
            // обратного, читает это же в подсказке внизу списка.
            let requested = args.trim();
            if requested.is_empty() {
                let active = crate::i18n::code();
                let (done, total) = crate::i18n::coverage(active);
                active_chat_log_mut(app).push(format!(
                    "ℹ {} — {}",
                    crate::t!("язык интерфейса: {} ({})", active, crate::i18n::native(active)),
                    crate::t!("переведено {} из {}", done, total)
                ));
                for lang in crate::i18n::available() {
                    let (done, total) = crate::i18n::coverage(lang.code);
                    let mark = if lang.code == active { "*" } else { " " };
                    active_chat_log_mut(app).push(format!(
                        "  {} {:<3} {:<9} {}/{}",
                        mark, lang.code, lang.native, done, total
                    ));
                }
                active_chat_log_mut(app).push(
                    crate::t!("сменить: /lang <код> · после перезапуска действует [ui] language")
                        .to_string(),
                );
                return;
            }
            // `auto` — не язык, а «определи по локали»: его понимает только
            // автоопределение, поэтому сворачиваем до кода заранее.
            let chosen = if requested.eq_ignore_ascii_case("auto") {
                crate::i18n::autodetect()
            } else {
                requested
            };
            if !crate::i18n::set(chosen) {
                let codes: Vec<&str> = crate::i18n::available()
                    .iter()
                    .map(|l| l.code)
                    .chain(std::iter::once("auto"))
                    .collect();
                active_chat_log_mut(app).push(format!(
                    "ℹ {}",
                    crate::t!("неизвестный язык '{}', доступны: {}", requested, codes.join(", "))
                ));
                return;
            }
            // Текст меняет ширину строк, а значит и переносы: кэш высот,
            // посчитанный старым языком, так же недостоверен, как посчитанный
            // старой темой.
            app.height_cache.borrow_mut().clear();
            // Канонический код, а не набранный: `/lang EN` должен отрапортовать
            // то имя, которое есть в сборке, а не эхо ввода.
            let active = crate::i18n::code();
            let (done, total) = crate::i18n::coverage(active);
            active_chat_log_mut(app).push(format!(
                "ℹ {} — {}",
                crate::t!("язык интерфейса: {} ({})", active, crate::i18n::native(active)),
                crate::t!("переведено {} из {}", done, total)
            ));
        }
        "/notify" => {
            // В отличие от `/rawxml` команде уезжать некуда: тост решает
            // приложение (см. `app::notify`), воркер соединения его не
            // касается. Отклик обязателен — тумблер невидим, и без строки в
            // журнале человек не узнает, в каком состоянии его оставил вызов.
            let on = match args.trim() {
                "" => !app.notify,
                "on" => true,
                "off" => false,
                other => {
                    active_chat_log_mut(app)
                        .push(format!("ℹ /notify accepts on|off (got '{other}')"));
                    return;
                }
            };
            app.notify = on;
            if on {
                let rooms = match app.ui.notifications.muc {
                    crate::config::MucNotify::All => "every message",
                    crate::config::MucNotify::Mentions => "mentions only",
                };
                active_chat_log_mut(app)
                    .push(format!("ℹ notifications on — rooms: {rooms}"));
            } else {
                active_chat_log_mut(app).push("ℹ notifications off".into());
            }
        }
        "/config" => {
            if args == "example" {
                let example = include_str!("../../xmpp-tui.example.toml");
                active_chat_log_mut(app)
                    .push("── Example config ──────────────────────────".into());
                for line in example.lines() {
                    active_chat_log_mut(app).push(line.into());
                }
            } else {
                // Показ текущего пути конфига
                match crate::config::config_path() {
                    Ok(p) => active_chat_log_mut(app).push(format!("Config path: {}", p.display())),
                    Err(e) => active_chat_log_mut(app)
                        .push(format!("⚠ Cannot determine config path: {e}")),
                }
            }
        }
        "/ft" => {
            // Раздел файлообмена по образцу `/muc`. Операции живут только
            // здесь: их тела переехали в `ft_upload_command` /
            // `ft_ibb_command` / `ft_status_command`, а голые ветки убраны —
            // иначе `/ft` вызывал бы диспатчер рекурсивно и в обход
            // перехвата «голая форма уехала под /ft».
            let sub = args.trim();
            if sub.is_empty() {
                let cmd = command_without_args("/ft");
                let usage = cmd.map_or("/ft <subcommand>", |c| c.usage);
                active_chat_log_mut(app).push(format!("ℹ Usage: {usage}"));
                return;
            }
            let (sub_cmd, sub_args) = match sub.split_once(' ') {
                Some((c, rest)) => (c, rest.trim()),
                None => (sub, ""),
            };
            match sub_cmd {
                "upload" => ft_upload_command(sub_args, app, cmd_tx),
                "ibb" => ft_ibb_command(sub_args, app, cmd_tx),
                "s5b" => ft_s5b_command(sub_args, app, cmd_tx),
                "s5b-proxy" => ft_s5b_proxy_command(sub_args, app, cmd_tx),
                // `status` — человеческое имя подкоманды: `/ft ft-status`
                // читается как опечатка с лишним дефисом.
                "status" => ft_status_command(app, cmd_tx),
                _ => {
                    active_chat_log_mut(app).push(format!(
                        "ℹ Unknown file transfer subcommand '{sub_cmd}'. Use: {}",
                        FT_SUBCOMMANDS.join(", ")
                    ));
                }
            }
        }
        "/mood" => {
            if args.is_empty() {
                // Показать текущее настроение
                let msg = match &app.own_mood {
                    Some(m) => format!("🎭 Current mood: {m}"),
                    None => "🎭 No mood set.".into(),
                };
                active_chat_log_mut(app).push(msg);
                // Значение и синтаксис разом: без аргументов команда раньше либо
                // только показывала, что есть, либо — при пустом значении — только
                // объясняла usage. Одно без другого заставляло гадать о втором.
                active_chat_log_mut(app)
                    .push("ℹ Usage: /mood <name> [text] · /mood none — clear".into());
                if !app.ui.send_mood {
                    active_chat_log_mut(app).push(
                        "ℹ Mood sending is disabled. Set [ui] send_mood = true in config.".into(),
                    );
                }
            } else if !app.ui.send_mood {
                active_chat_log_mut(app).push("✋ Mood sending is disabled in config ([ui] send_mood = true). Receiving works always.".into());
            } else {
                let (mood_name, mood_text) = match args.split_once(' ') {
                    Some((name, rest)) => (name, Some(rest.to_string())),
                    None => (args, None),
                };
                if mood_name == "none" {
                    // Сброс настроения
                    let _ = cmd_tx.send(XmppCommand::SetMood {
                        mood: None,
                        text: None,
                    });
                    app.own_mood = None;
                    active_chat_log_mut(app).push("🎭 Mood cleared.".into());
                } else {
                    let _ = cmd_tx.send(XmppCommand::SetMood {
                        mood: Some(mood_name.to_string()),
                        text: mood_text.clone(),
                    });
                    app.own_mood = match mood_text {
                        Some(t) if !t.is_empty() => Some(format!("{mood_name} ({t})")),
                        _ => Some(mood_name.to_string()),
                    };
                    let msg = format!(
                        "🎭 Mood set to: {}",
                        app.own_mood.as_deref().unwrap_or("none")
                    );
                    active_chat_log_mut(app).push(msg);
                }
            }
        }
        "/status" => {
            if args.is_empty() {
                // Показать текущий статус
                let show_str = app.own_status_show.clone().unwrap_or_else(|| "chat".into());
                let status_part = app.own_status_text.clone().filter(|s| !s.is_empty());
                match status_part {
                    Some(t) => active_chat_log_mut(app).push(format!(
                        "● Status: {show_str} — {t}"
                    )),
                    None => active_chat_log_mut(app).push(format!(
                        "● Status: {show_str}"
                    )),
                }
                // Синтаксис рядом со значением (2026-12-23): без аргументов
                // команда показывала только одно из двух — либо значение, либо
                // подсказку; теперь показывает и то, и другое. Значение локальное:
                // сервер его обратно не отдаёт (см. /help status).
                active_chat_log_mut(app)
                    .push("ℹ Usage: /status [chat|away|dnd|xa] [message]".into());
                // Режим шифрования рядом: `/status` спрашивают, чтобы увидеть
                // «как я сейчас выгляжу», а «шифрую ли я» — часть ответа.
                let encrypt_line =
                    format!("🔐 encrypt: {} (подробности в /ox)", app.ox_encrypt_mode);
                active_chat_log_mut(app).push(encrypt_line);
            } else {
                let parts: Vec<&str> = args.splitn(2, ' ').collect();
                let show_arg = parts[0];
                let status_arg = parts.get(1).map(|s| s.to_string());

                match show_arg {
                    "chat" | "away" | "dnd" | "xa" => {
                        let _ = cmd_tx.send(XmppCommand::SetStatus {
                            show: Some(show_arg.to_string()),
                            status: status_arg.clone(),
                        });
                        // Обновляем локальное состояние
                        app.own_status_show = Some(show_arg.to_string());
                        if let Some(ref t) = status_arg {
                            app.own_status_text = Some(t.clone());
                        }
                        let msg = match &status_arg {
                            Some(t) if !t.is_empty() => format!("● Status set to: {show_arg} — {t}"),
                            _ => format!("● Status set to: {show_arg}"),
                        };
                        active_chat_log_mut(app).push(msg);
                    }
                    _ => {
                        active_chat_log_mut(app).push(format!(
                            "⚠ Invalid status '{show_arg}'. Use: chat, away, dnd, xa"
                        ));
                    }
                }
            }
        }
        "/ox" => {
            match parse_ox_sub(args) {
                OxSub::Status => {
                    // Собираем данные заранее, чтобы избежать borrow conflicts
                    let lines: Vec<String> = if !app.ox_active {
                        vec!["🔑 OX (XEP-0373): disabled".into()]
                    } else {
                        let mut lines = vec!["🔑 OX (XEP-0373): enabled".into()];
                        match &app.ox_fingerprint {
                            Some(fpr) => lines.push(format!("   Fingerprint: {fpr}")),
                            None => lines.push("   Fingerprint: unknown (not connected)".into()),
                        }
                        lines.extend(ox_mode_lines(app));
                        let contacts = app.ox_contacts.clone();
                        lines.push(format!("   Keys in store: {} contact(s)", contacts.len()));
                        let now = ox_now_secs();
                        for c in &contacts {
                            lines.push(ox_contact_row(c, now));
                        }
                        let n = app.ox_cached_keys.len();
                        if n > 0 {
                            let keys: Vec<(String, String)> = app.ox_cached_keys.clone();
                            lines.push(format!("   Seen on the wire this session: {n}"));
                            for (jid, fpr) in &keys {
                                lines.push(format!("     {jid}  …{fpr:.16}"));
                            }
                        }
                        lines
                    };
                    let log = active_chat_log_mut(app);
                    for line in &lines {
                        log.push(line.clone());
                    }
                }
                OxSub::Publish => {
                    let _ = cmd_tx.send(XmppCommand::PublishOxKey);
                    active_chat_log_mut(app).push("→ Publishing OX public key via PEP…".into());
                }
                OxSub::Fingerprint => {
                    let msg = match &app.ox_fingerprint {
                        Some(fpr) => format!("🔑 OX fingerprint: {fpr}"),
                        None => "🔑 OX fingerprint: unknown (OX disabled or not connected)".into(),
                    };
                    active_chat_log_mut(app).push(msg);
                }
                OxSub::Fetch(jid) => {
                    let _ = cmd_tx.send(XmppCommand::FetchOxKeys(jid.clone()));
                    active_chat_log_mut(app).push(format!("→ запрошил ключи {jid} через PEP…"));
                }
                OxSub::Keys => {
                    // Зеркало хранилища локальное и свежее после каждой
                    // операции с ключами; всё равно просим актуальный снимок —
                    // `/ox keys` может быть первым вопросом после чужого
                    // publish, а соврать оно обязано не дольше, чем живёт запрос.
                    let _ = cmd_tx.send(XmppCommand::ListOxKeys);
                    let lines: Vec<String> = if !app.ox_keystore_available {
                        vec!["🔑 OX: хранилища ключей нет (OpenPGP выключён для аккаунта?)".into()]
                    } else if app.ox_contacts.is_empty() {
                        vec![
                            "🔑 OX: в хранилище нет ни одного ключа — /ox fetch <jid> или /ox import <файл> <jid>".into(),
                        ]
                    } else {
                        let contacts = app.ox_contacts.clone();
                        let mut lines = vec![format!("🔑 ключи контактов ({}):", contacts.len())];
                        let now = ox_now_secs();
                        lines.extend(contacts.iter().map(|c| ox_contact_row(c, now)));
                        lines
                    };
                    let log = active_chat_log_mut(app);
                    for line in &lines {
                        log.push(line.clone());
                    }
                }
                OxSub::Key(jid) => {
                    let bare = roster_key(&jid.to_string());
                    let found = app
                        .ox_contacts
                        .iter()
                        .find(|c| roster_key(&c.jid) == bare)
                        .cloned();
                    match found {
                        None => active_chat_log_mut(app).push(format!(
                            "ℹ ключа {jid} в хранилище нет — /ox fetch {jid}"
                        )),
                        Some(contact) => {
                            let now = ox_now_secs();
                            let header = ox_contact_row(&contact, now);
                            match ox_read_key(&app.jid, &contact.fingerprint) {
                                Err(e) => {
                                    active_chat_log_mut(app).push(format!("ℹ {header}\n   {e}"))
                                }
                                Ok(armor) => {
                                    let log = active_chat_log_mut(app);
                                    log.push(header);
                                    log.push(format!(
                                        "   armor: {} байт (сверить вне полосы):",
                                        armor.len()
                                    ));
                                    for line in armor.lines() {
                                        log.push(format!("   {line}"));
                                    }
                                }
                            }
                        }
                    }
                }
                OxSub::Import { path, to } => match ox_key_owner(app, to) {
                    None => active_chat_log_mut(app).push(
                        "ℹ не знаю, кому принадлежит ключ: /ox import <файл> <jid> \
                         (или открой чат с этим контактом)"
                            .into(),
                    ),
                    Some(to) => match std::fs::metadata(&path) {
                        Err(e) => active_chat_log_mut(app).push(format!("ℹ {path}: {e}")),
                        Ok(meta) if meta.len() > MAX_OX_KEY_FILE => {
                            active_chat_log_mut(app).push(format!(
                                "⚠ {path}: {} байт — публичный ключ весит единицы KiB, \
                                 читать это в ленту не буду",
                                meta.len()
                            ))
                        }
                        // Байты, не строка: `gpg --export` по умолчанию пишет
                        // бинарный OpenPGP, а read_to_string на нём честится
                        // UTF-8-ошибкой. Нормализуем в armor здесь — движку и
                        // хранилищу текст нужен всегда.
                        Ok(_) => match std::fs::read(&path)
                            .map_err(|e| format!("{path}: {e}"))
                            .and_then(|bytes| crate::xep_0373::normalize_public_armor(&bytes))
                        {
                            Err(e) => active_chat_log_mut(app).push(format!("ℹ {e}")),
                            Ok(armored) => {
                                let _ = cmd_tx.send(XmppCommand::ImportOxKey {
                                    to: to.clone(),
                                    armored,
                                });
                                active_chat_log_mut(app)
                                    .push(format!("→ импортирую ключ {path} для {to}…"));
                            }
                        },
                    },
                },
                OxSub::Export { path, to } => match ox_key_owner(app, to) {
                    None => active_chat_log_mut(app).push(
                        "ℹ не знаю, чей ключ сохранять: /ox export <jid> <файл> \
                         (или открой чат с этим контактом)"
                            .into(),
                    ),
                    Some(to) => {
                        let bare = roster_key(&to.to_string());
                        let fingerprint = app
                            .ox_contacts
                            .iter()
                            .find(|c| roster_key(&c.jid) == bare)
                            .map(|c| c.fingerprint.clone());
                        match fingerprint {
                            None => active_chat_log_mut(app)
                                .push(format!("ℹ ключа {to} в хранилище нет — /ox fetch {to}")),
                            Some(fpr) => {
                                let written = ox_read_key(&app.jid, &fpr).and_then(|armor| {
                                    if let Some(parent) = std::path::Path::new(&path).parent() {
                                        if !parent.as_os_str().is_empty() {
                                            std::fs::create_dir_all(parent)
                                                .map_err(|e| format!("{path}: {e}"))?;
                                        }
                                    }
                                    crate::secret::write_private(
                                        std::path::Path::new(&path),
                                        armor.as_bytes(),
                                    )
                                    .map_err(|e| format!("{path}: {e}"))
                                });
                                match written {
                                    Err(e) => active_chat_log_mut(app).push(format!("⚠ {e}")),
                                    Ok(()) => active_chat_log_mut(app).push(format!(
                                        "🔑 ключ {to} (…{fpr:.16}) записан в {path}"
                                    )),
                                }
                            }
                        }
                    }
                },
                OxSub::ExportSelf { path, secret } => {
                    // Свой ключ берём из менеджера, а не из файла вслепую:
                    // `public.key` мог не дожить до наших дней, а менеджер
                    // выводит публичный из секретного. Открыть его можно и без
                    // соединения — на диск смотрим, не на сервер.
                    match crate::xep_0373::OxManager::open_for(&app.jid) {
                        Err(e) => active_chat_log_mut(app)
                            .push(format!("ℹ хранилище ключей не открылось: {e}")),
                        Ok(mgr) => {
                            let armor = if secret {
                                mgr.secret_key_armored()
                            } else {
                                mgr.public_key_armored()
                            };
                            match armor {
                                Err(e) => active_chat_log_mut(app)
                                    .push(format!("ℹ ключа пока нет ({e}) — появится после /ox publish")),
                                Ok(armor) => {
                                    let fpr = mgr.fingerprint().unwrap_or_default();
                                    let written = (|| -> Result<(), String> {
                                        if let Some(parent) =
                                            std::path::Path::new(&path).parent()
                                        {
                                            if !parent.as_os_str().is_empty() {
                                                std::fs::create_dir_all(parent)
                                                    .map_err(|e| format!("{path}: {e}"))?;
                                            }
                                        }
                                        // Секретку — только под 0600 (она без
                                        // пароля), публичную — как обычный вывод.
                                        if secret {
                                            crate::secret::write_private(
                                                std::path::Path::new(&path),
                                                armor.as_bytes(),
                                            )
                                            .map_err(|e| format!("{path}: {e}"))?;
                                        } else {
                                            std::fs::write(&path, armor.as_bytes())
                                                .map_err(|e| format!("{path}: {e}"))?;
                                        }
                                        Ok(())
                                    })();
                                    match written {
                                        Err(e) => active_chat_log_mut(app)
                                            .push(format!("⚠ {e}")),
                                        Ok(()) => {
                                            let log = active_chat_log_mut(app);
                                            if secret {
                                                log.push(format!(
                                                    "🔑 секретный ключ (…{fpr:.16}) записан в {path} — файл без пароля, 0600: берегите от чужих глаз"
                                                ));
                                            } else {
                                                log.push(format!(
                                                    "🔑 публичный ключ (…{fpr:.16}) записан в {path}"
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                OxSub::ImportSelfSecret { path, force } => {
                    match std::fs::metadata(&path) {
                        Err(e) => active_chat_log_mut(app).push(format!("ℹ {path}: {e}")),
                        Ok(meta) if meta.len() > MAX_OX_KEY_FILE => {
                            active_chat_log_mut(app).push(format!(
                                "⚠ {path}: {} байт — секретный ключ весит единицы KiB, \
                                 читать это в ленту не буду",
                                meta.len()
                            ))
                        }
                        Ok(_) => match std::fs::read(&path) {
                            Err(e) => active_chat_log_mut(app).push(format!("ℹ {path}: {e}")),
                            Ok(bytes) => {
                                // Проверка ключа, перезапись и права — на стороне
                                // движка: там же, где живёт менеджер, который
                                // начнёт этим ключом подписывать.
                                let _ = cmd_tx.send(XmppCommand::ImportOxSecretKey {
                                    bytes,
                                    force,
                                });
                                active_chat_log_mut(app).push(format!(
                                    "→ импортирую свой секретный ключ из {path}…"
                                ));
                            }
                        },
                    }
                }
                OxSub::Trust(jid) => {
                    let _ = cmd_tx.send(XmppCommand::TrustOxKey(jid.to_bare()));
                }
                OxSub::Forget(jid) => {
                    let _ = cmd_tx.send(XmppCommand::ForgetOxKey(jid.to_bare()));
                }
                OxSub::Republish(jid) => {
                    let _ = cmd_tx.send(XmppCommand::RepublishOxKey(jid.to_bare()));
                }
                OxSub::Encrypt { mode: Some(mode), contact: None, .. } => {
                    let _ = cmd_tx.send(XmppCommand::SetOxEncrypt(mode));
                    active_chat_log_mut(app)
                        .push(format!("→ режим шифрования аккаунта: {}…", crate::xmpp::ox_mode_label(mode)));
                }
                OxSub::Encrypt { mode: Some(mode), contact: Some(jid), .. } => {
                    let _ = cmd_tx.send(XmppCommand::SetOxContactEncrypt {
                        bare: jid.to_bare(),
                        mode: Some(mode),
                    });
                    active_chat_log_mut(app).push(format!(
                        "→ режим шифрования {jid}: {}…",
                        crate::xmpp::ox_mode_label(mode)
                    ));
                }
                OxSub::Encrypt { mode: None, contact: Some(jid), .. } => {
                    let _ = cmd_tx.send(XmppCommand::SetOxContactEncrypt {
                        bare: jid.to_bare(),
                        mode: None,
                    });
                    active_chat_log_mut(app).push(format!("→ снимаю исключение {jid}…"));
                }
                OxSub::Encrypt { mode: None, contact: None, .. } => {
                    let lines = ox_mode_lines(app);
                    let log = active_chat_log_mut(app);
                    for line in &lines {
                        log.push(line.clone());
                    }
                }
                OxSub::Help => {
                    let log = active_chat_log_mut(app);
                    log.push("── OX commands ─────────────────────────".into());
                    log.push("  /ox                        — режим, отпечаток, ключи".into());
                    log.push("  /ox publish                — опубликовать свой ключ в PEP".into());
                    log.push("  /ox fingerprint            — отпечаток целиком".into());
                    log.push("  /ox fetch <jid>            — достать ключ собеседника из PEP".into());
                    log.push("  /ox keys                   — что лежит в хранилище".into());
                    log.push("  /ox key <jid>              — armor-ключ (сверить вне полосы)".into());
                    log.push("  /ox import <файл> [jid]    — импортировать публичный ключ".into());
                    log.push("  /ox import --secret [--force] <файл> — поставить свой секретный".into());
                    log.push("  /ox export [jid] <файл>    — сохранить armor на диск".into());
                    log.push("  /ox export --self <файл>   — свой публичный ключ".into());
                    log.push("  /ox export --secret <файл> — свой секретный (0600, без пароля)".into());
                    log.push("  /ox trust <jid>            — принять новый отпечаток".into());
                    log.push("  /ox forget <jid>           — удалить ключ из хранилища".into());
                    log.push("  /ox encrypt <off|auto|always> [jid] — режим шифрования".into());
                    log.push("  /ox encrypt reset <jid>    — снять персональное исключение".into());
                    log.push("  /ox republish <jid>        — опубликовать чужой ключ в его PEP".into());
                }
                OxSub::Bad(message) => active_chat_log_mut(app).push(message),
            }
        }
        "/bookmarks" => {
            // Запрашиваем свежий список букмарков с сервера и показываем буфер.
            let idx = app.populate_bookmarks_buffer();
            app.activate_buffer(idx);
            let _ = cmd_tx.send(XmppCommand::RequestBookmarks);
        }
        "/bookmark" if !args.is_empty() => {
            // /bookmark <room> [--name N] [--nick N] [--password P] [--autojoin yes/no]
            // /bookmark --remove <room>
            let args_str = args.trim();
            if args_str.starts_with("--remove") || args_str.starts_with("-r") {
                let room = args_str.split_whitespace().last().unwrap_or("").to_string();
                if room.is_empty() || room.starts_with('-') {
                    active_chat_log_mut(app).push("Usage: /bookmark --remove <room>".into());
                } else {
                    let clean_room = canonical_bare_jid(&room).unwrap_or(room);
                    let _ = cmd_tx.send(XmppCommand::RetractBookmark {
                        room: clean_room.clone(),
                    });
                    active_chat_log_mut(app).push(format!("🗑 Removing bookmark for {clean_room}…"));
                }
            } else {
                // Парсим позиционные и именованные аргументы
                let tokens: Vec<&str> = args_str.split_whitespace().collect();
                let mut room = String::new();
                let mut name: Option<String> = None;
                let mut nick: Option<String> = None;
                let mut password: Option<String> = None;
                let mut autojoin = true;

                let mut i = 0;
                while i < tokens.len() {
                    match tokens[i] {
                        "--name" | "-n" => {
                            i += 1;
                            if i < tokens.len() {
                                name = Some(tokens[i].to_string());
                            }
                        }
                        "--nick" => {
                            i += 1;
                            if i < tokens.len() {
                                nick = Some(tokens[i].to_string());
                            }
                        }
                        "--password" | "-p" => {
                            i += 1;
                            if i < tokens.len() {
                                password = Some(tokens[i].to_string());
                            }
                        }
                        "--autojoin" | "-a" => {
                            i += 1;
                            if i < tokens.len() {
                                autojoin = matches!(tokens[i], "yes" | "true" | "1");
                            }
                        }
                        token if room.is_empty() => {
                            room = token.to_string();
                        }
                        _ => {}
                    }
                    i += 1;
                }

                if room.is_empty() {
                    active_chat_log_mut(app).push(
                        "Usage: /bookmark <room> [--name N] [--nick N] [--password P] [--autojoin yes/no]".into()
                    );
                } else {
                    let clean_room = canonical_bare_jid(&room).unwrap_or(room);
                    let _ = cmd_tx.send(XmppCommand::PublishBookmark {
                        room: clean_room.clone(),
                        name,
                        nick,
                        password,
                        autojoin,
                    });
                    active_chat_log_mut(app)
                        .push(format!("📑 Publishing bookmark for {clean_room}…"));
                }
            }
        }
        "/topic" if !args.is_empty() => {
            // Комнату отличает тип буфера — тот же признак, что у `/occupants`:
            // JID заполнен и у личного чата. Менять тему в переписке один-на-один
            // негде, а молча проглотить команду — значит соврать пользователю.
            let (is_muc, room) = {
                let active = app.buffers.active();
                (active.kind == BufferKind::Muc, active.jid.clone())
            };
            match (is_muc, room) {
                (true, Some(room)) => {
                    let topic = args.to_string();
                    let _ = cmd_tx.send(XmppCommand::SetTopic {
                        room: room.clone(),
                        topic: topic.clone(),
                    });
                    // Локально — только факт отправки. Настоящая смена темы
                    // приходит эхом от сервера (`RoomTopic`): если сервер её не
                    // принял, подтверждение не появится и обман вскроется.
                    active_chat_log_mut(app).push(format!("📋 Topic sent to {room}: {topic}"));
                }
                _ => {
                    active_chat_log_mut(app).push("ℹ Not a MUC room — no topic to set.".into());
                }
            }
        }
        "/nick" if !args.is_empty() => {
            // Комната опознаётся типом буфера (тот же признак, что у `/topic`):
            // ник — свойство участия, а оно есть только в MUC.
            let (is_muc, room) = {
                let active = app.buffers.active();
                (active.kind == BufferKind::Muc, active.jid.clone())
            };
            let nick = args.trim();
            match (is_muc, room) {
                (true, Some(room)) => {
                    if nick.contains('/') {
                        // `/` разделяет JID на голову и ресурс: ник с ним
                        // разобрался бы как `room/a` + ресурс `b`, а не как ник
                        // `a/b`. Здесь это сказать дешевле, чем разбираться с
                        // ошибкой парсера на стороне соединения.
                        active_chat_log_mut(app)
                            .push(format!("⚠ Nick '{nick}' cannot contain '/'."));
                    } else {
                        let _ = cmd_tx.send(XmppCommand::ChangeNick {
                            room: room.clone(),
                            nick: nick.to_string(),
                        });
                        // Только факт отправки: ником, под которым мы стоим,
                        // делится эхо сервера (`RoomNick`) — до него предыдущее
                        // имя остаётся истиной, и подтверждение здесь было бы
                        // обещанием, которое 409 уже не отзовёт.
                        active_chat_log_mut(app)
                            .push(format!("🏷 Nick change sent to {room}: {nick}"));
                    }
                }
                _ => {
                    active_chat_log_mut(app).push("ℹ Not a MUC room — no nick to change.".into());
                }
            }
        }
        "/help" | "/h" => {
            // Аргумент — тема. Страница длиннее строки справочника и печатается
            // в тот же буфер, где уже работают перенос по ширине, прокрутка,
            // Home/End, `/copy` и `/search`; отдельный экран под это значил бы
            // четвёртое значение Esc.
            if let Some(topic) = crate::help::find(args) {
                let log = active_chat_log_mut(app);
                log.push(format!("── {} ──", topic.title));
                for line in topic.body.trim_start_matches('\n').lines() {
                    log.push(line.to_string());
                }
                return;
            }
            if !args.trim().is_empty() {
                let word = args.trim().to_string();
                let log = active_chat_log_mut(app);
                log.push(format!(
                    "ℹ No help topic named '{word}'. Tab after /help browses \
                     every page; /help prints the command table."
                ));
                return;
            }
            let log = active_chat_log_mut(app);
            log.push("── Commands ──────────────────────────────".into());
            for c in COMMAND_HELP {
                log.push(format!("  {:<21}— {}", c.usage, c.about));
            }
            let aliases = COMMAND_ALIASES
                .iter()
                .map(|(alias, target)| format!("/{alias} → /{target}"))
                .collect::<Vec<_>>()
                .join("  ");
            log.push(format!("  {aliases}"));
            log.push("".into());
            log.push(
                "  /help <topic>        — one long page for a command or a term; \
                 Tab after /help browses them"
                    .into(),
            );
            log.push("".into());
            log.push("── Keys ──────────────────────────────────".into());
            const KEYS: &[(&str, &str)] = &[
                ("Enter", "send message to current target"),
                ("Tab / Shift+Tab", "complete JID, command or file path"),
                ("Esc", "toggle focus: Input ↔ Roster"),
                ("Up / Down (Input)", "input history — ui.keys.up/down"),
                ("Up / Down (Roster)", "select contact"),
                ("Enter (Roster)", "open chat with contact"),
                ("Enter / click (Hotlist)", "open that unread chat"),
                ("Home / End (Roster)", "first / last contact"),
                ("PageUp / PageDown", "scroll chat a page — ui.keys.page"),
                ("Home / End", "jump to top / bottom of buffer"),
                ("Ctrl+F", "search within buffer (Esc to exit)"),
                ("Alt+N / Alt+P", "next / previous buffer"),
                ("Ctrl+Tab / Ctrl+PgDn", "next buffer"),
                ("Ctrl+Shift+Tab / Ctrl+PgUp", "previous buffer"),
                ("Menu / F10", "context menu on the selected row / last message"),
                ("Ctrl+q (empty input)", "quit"),
                ("Mouse scroll", "chat / roster — ui.keys.wheel (chat by default)"),
                ("Ctrl+mouse scroll", "input history over the chat — ui.keys.ctrl_wheel"),
                ("Left click (roster)", "open chat"),
                ("Right click", "context menu — items follow what is under the cursor"),
            ];
            for (key, desc) in KEYS {
                log.push(format!("  {:<21}— {}", key, desc));
            }
            log.push("".into());
            log.push("Just type to send to current target".into());
        }
        "/rawxml" => {
            // Флаг двусторонний: копия в приложении нужна, чтобы второй
            // `/rawxml` без аргумента переключил состояние обратно, а печатать
            // станции решает воркер соединения — ему уезжает команда.
            let on = match args.trim() {
                "" => !app.rawxml,
                "on" => true,
                "off" => false,
                other => {
                    active_chat_log_mut(app)
                        .push(format!("ℹ /rawxml accepts on|off (got '{other}')"));
                    return;
                }
            };
            app.rawxml = on;
            let _ = cmd_tx.send(XmppCommand::SetStanzaLog { on });
            // Отметка в самом журнале обязательна: без неё включённая вкладка
            // выглядит пустым экраном, а не пустым пока потоком. При
            // включении срезается и подсказка первого запуска, и лог прежнего
            // включения — станции старого сеанса в новом окне искать никто не
            // будет, а смешать их легче лёгкого.
            if let Some(idx) = app
                .buffers
                .buffers
                .iter()
                .position(|b| b.kind == BufferKind::Debug)
            {
                let buf = &mut app.buffers.buffers[idx];
                if on {
                    buf.clear_lines();
                    buf.push_notice("ℹ stanza log on");
                } else {
                    buf.push_notice("ℹ stanza log off");
                }
            }
            active_chat_log_mut(app).push(format!(
                "🔌 stanza log {} — incoming stanzas go to the ⚙ tab",
                if on { "on" } else { "off" }
            ));
        }
        "/memory" => {
            report_memory(app);
        }
        // Команда из справочника, у которой ветка отфильтрована guard'ом
        // `!args.is_empty()`, — это неполный вызов, а не неизвестная команда.
        _ => match command_without_args(&cmd) {
            Some(c) => active_chat_log_mut(app).push(format!("Usage: {}", c.usage)),
            None => active_chat_log_mut(app).push(format!("Unknown: {cmd}. Try /help")),
        },
    }
}

/// Показать потребление памяти ключевыми коллекциями.
pub fn report_memory(app: &mut App) {
    // Собираем метрики с App (immutable)
    let rss_kb = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            let page_count: usize = s.split_whitespace().nth(1)?.parse().ok()?;
            Some(page_count * 4096 / 1024)
        });
    let buf_count = app.buffers.buffers.len();
    let total_msgs: usize = app.buffers.buffers.iter().map(|b| b.messages.len()).sum();
    let total_stamps: usize = app.buffers.buffers.iter().map(|b| b.stamps.len()).sum();
    let msg_bytes: usize = app
        .buffers
        .buffers
        .iter()
        .flat_map(|b| b.messages.iter())
        .map(|s| s.capacity())
        .sum();
    let string_sz = std::mem::size_of::<String>();
    let vec_overhead: usize = app
        .buffers
        .buffers
        .iter()
        .map(|b| {
            b.messages.capacity() * string_sz
                + b.stamps.capacity() * std::mem::size_of::<Option<i64>>()
        })
        .sum();

    let mut buf_details: Vec<(String, usize, usize)> = Vec::new();
    for buf in &app.buffers.buffers {
        if buf.messages.len() > 10 {
            let jid = buf.jid.as_deref().unwrap_or(&buf.title).to_string();
            let content: usize = buf.messages.iter().map(|s| s.capacity()).sum();
            buf_details.push((jid, buf.messages.len(), content));
        }
    }

    let roster_entries = app.roster.len();
    let roster_jid_bytes: usize = app
        .roster
        .values()
        .map(|e| e.jid.capacity() + e.display.capacity())
        .sum();
    let roster_groups: usize = app
        .roster
        .values()
        .map(|e| e.groups.iter().map(|g| g.capacity()).sum::<usize>())
        .sum();
    let res_entries = app.contact_resources.len();
    let res_cnt: usize = app.contact_resources.values().map(|v| v.len()).sum();
    let occ_rooms = app.room_occupants.len();
    let occ_cnt: usize = app.room_occupants.values().map(|v| v.len()).sum();
    let hist_len = app.input_history.len();
    let input_cap: usize = app.input_history.iter().map(|s| s.capacity()).sum();

    let mut kind_counts: Vec<(BufferKind, usize, usize)> = Vec::new();
    for kind in &[
        BufferKind::Chat,
        BufferKind::Muc,
        BufferKind::Status,
        BufferKind::Hotlist,
        BufferKind::Debug,
        BufferKind::Search,
        BufferKind::Bookmarks,
    ] {
        let cnt = app
            .buffers
            .buffers
            .iter()
            .filter(|b| b.kind == *kind)
            .count();
        let msgs: usize = app
            .buffers
            .buffers
            .iter()
            .filter(|b| b.kind == *kind)
            .map(|b| b.messages.len())
            .sum();
        if cnt > 0 {
            kind_counts.push((*kind, cnt, msgs));
        }
    }

    // Читаем значения до mutable borrow
    let mam_page_size = app.mam_engine.config().page_size;
    // Печатаем в буфер (mutable)
    let log = active_chat_log_mut(app);
    log.push(format!("── Memory ── PID {}", std::process::id()));
    if let Some(kb) = rss_kb {
        log.push(format!(
            "  RSS:          {kb:>8} KB  ({:.1} MB)",
            kb as f64 / 1024.0
        ));
    }

    log.push("── Buffers ──".into());
    log.push(format!("  buffers:      {:>8}", buf_count));
    log.push(format!("  messages:     {:>8}", total_msgs));
    log.push(format!("  stamps:       {:>8}", total_stamps));
    log.push(format!("  msg content:  {:>8} KB", msg_bytes / 1024));
    log.push(format!(
        "  vec overhead: {:>8} KB",
        (msg_bytes + vec_overhead) / 1024
    ));
    for (jid, n, bytes) in &buf_details {
        log.push(format!("    {jid:30} {n:>5} msg {:>6} KB", bytes / 1024));
    }

    log.push("── Roster ──".into());
    log.push(format!("  entries:      {:>8}", roster_entries));
    log.push(format!(
        "  jid+display:  {:>8} KB",
        (roster_jid_bytes + roster_groups) / 1024
    ));

    log.push("── Contact resources ──".into());
    log.push(format!("  entries:      {:>8}", res_entries));
    log.push(format!("  resources:    {:>8}", res_cnt));

    log.push("── MUC occupants ──".into());
    log.push(format!("  rooms:        {:>8}", occ_rooms));
    log.push(format!("  occupants:    {:>8}", occ_cnt));

    log.push("── MAM state ──".into());
    log.push(format!("  page size:    {:>8}", mam_page_size));

    log.push("── Other ──".into());
    log.push(format!("  input hist:   {:>8}", hist_len));
    log.push(format!("  input hist KB:{:>8} KB", input_cap / 1024));

    log.push("── Buffer types ──".into());
    for (kind, cnt, msgs) in &kind_counts {
        log.push(format!("  {kind:?}: {cnt} bufs, {msgs} msgs"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_harness::{drain_commands, make_app};
    use tokio::sync::mpsc;

    fn assert_log_contains(app: &App, needle: &str) {
        let log = active_chat_log(app);
        assert!(
            log.iter().any(|l| l.contains(needle)),
            "ожидалась строка с {needle:?}, лог: {log:?}"
        );
    }

    /// Путь с пробелом — единый аргумент: раньше он обрывался на первом пробеле,
    /// и команда читала несуществующий файл. Кавычки снимаются токенизатором
    /// ([`crate::cmdline`]), имя доходит до запроса слота целым.
    #[test]
    fn test_upload_reads_a_quoted_path_with_a_space() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-up-").unwrap();
        std::fs::write(dir.path().join("my file.txt"), b"payload").unwrap();

        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ft upload '{}'", dir.path().join("my file.txt").display()),
            &mut app,
            &tx,
        );

        let cmds = drain_commands(&mut rx);
        let filename = cmds.iter().find_map(|c| match c {
            XmppCommand::FileTransfer(crate::xep_0363::FtCommand::RequestSlotPath { filename, .. }) => {
                Some(filename.clone())
            }
            _ => None,
        });
        assert_eq!(
            filename.as_deref(),
            Some("my file.txt"),
            "аргумент обрезал путь: {cmds:?}"
        );
    }

    /// Контакт в ростере — единственный случай, где `/roster remove` обязан спросить.
    fn in_roster(app: &mut App, jid: &str) {
        app.roster.insert(
            roster_key(jid),
            crate::app::RosterEntry {
                jid: jid.into(),
                display: jid.split('@').next().unwrap_or(jid).into(),
                presence: crate::app::RosterPresence::Online,
                groups: Vec::new(),
                roster_name: None,
            },
        );
    }

    /// Адреса в ростере нет — спрашивать не про что: из списка удалять нечего,
    /// действие действует с первого вызова (окно подтверждения при этом пустое).
    #[test]
    fn test_вне_ростера_удаляет_сразу_без_подтверждения() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        assert!(app.roster.is_empty(), "предпосылка: ростер пуст");
        app.buffers.get_or_create_chat("stranger@example.org");

        handle_command("/roster remove stranger@example.org", &mut app, &tx);

        let cmds = drain_commands(&mut rx);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                XmppCommand::RosterRemove { jid } if jid.to_string() == "stranger@example.org"
            )),
            "адрес вне ростера удаляется с первого вызова, получено: {cmds:?}"
        );
        assert_eq!(app.pending_removal, None, "слот подтверждения не взводится");
    }

    #[test]
    fn test_удаление_контакта_требует_подтверждения() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();

        in_roster(&mut app, "someone@example.org");
        app.buffers
            .get_or_create_chat("someone@example.org");
        // Первый вызов — только предупреждение, никакого RosterRemove
        handle_command("/roster remove someone@example.org", &mut app, &tx);

        assert_eq!(
            app.pending_removal,
            Some("someone@example.org".into())
        );
        assert_log_contains(&app, "⚠ /roster remove someone@example.org");
        assert_log_contains(
            &app,
            "Для подтверждения введите /roster remove someone@example.org ещё раз",
        );
        assert!(
            drain_commands(&mut rx).is_empty(),
            "первый вызов не шлёт XMPP-команду"
        );
    }

    #[test]
    fn test_повтор_тот_же_jid_удаляет() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();

        app.buffers
            .get_or_create_chat("someone@example.org");
        // Взводим подтверждение
        handle_command("/roster remove someone@example.org", &mut app, &tx);
        drain_commands(&mut rx); // сброс
        app.buffers.active_mut().messages.clear();

        // Повторный вызов — удаление происходит
        handle_command("/roster remove someone@example.org", &mut app, &tx);

        assert_eq!(app.pending_removal, None, "слот сброшен");
        let cmds = drain_commands(&mut rx);
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                XmppCommand::RosterRemove { jid } if jid.to_string() == "someone@example.org"
            )),
            "ожидался RosterRemove, получено: {cmds:?}"
        );
    }

    #[test]
    fn test_другая_команда_снимает_подтверждение() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();

        in_roster(&mut app, "someone@example.org");
        app.buffers
            .get_or_create_chat("someone@example.org");
        // Взводим
        handle_command("/roster remove someone@example.org", &mut app, &tx);
        drain_commands(&mut rx);
        app.buffers.active_mut().messages.clear();

        // другая команда — сбрасывает слот
        handle_command("/help", &mut app, &tx);

        assert_eq!(
            app.pending_removal, None,
            "любая другая команда снимает окно подтверждения"
        );

        // повторный /roster remove — снова просит подтвердить
        handle_command("/roster remove someone@example.org", &mut app, &tx);
        assert_eq!(
            app.pending_removal,
            Some("someone@example.org".into())
        );
        assert!(
            drain_commands(&mut rx).is_empty(),
            "после сброса снова не шлёт RosterRemove"
        );
    }

    #[test]
    fn test_подтверждение_не_распространяется_на_другой_jid() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();

        in_roster(&mut app, "alice@example.org");
        in_roster(&mut app, "bob@example.org");
        app.buffers
            .get_or_create_chat("alice@example.org");
        app.buffers
            .get_or_create_chat("bob@example.org");
        // Взводим на alice
        handle_command("/roster remove alice@example.org", &mut app, &tx);
        drain_commands(&mut rx);
        app.buffers.active_mut().messages.clear();

        // Пробуем удалить bob — должен сбросить alice и просить для bob
        handle_command("/roster remove bob@example.org", &mut app, &tx);

        assert_eq!(
            app.pending_removal,
            Some("bob@example.org".into()),
            "слот переключился на другой JID"
        );
        assert!(
            drain_commands(&mut rx).is_empty(),
            "для нового JID тоже не шлёт RosterRemove без подтверждения"
        );
    }

    // --- Кап размера файла: решение принимается до чтения (F6) --------------

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn test_файл_сверх_капа_отвергается() {
        assert_eq!(
            upload_size_verdict(2048 * MIB, None, 50 * MIB),
            UploadSize::Refuse {
                limit: 50 * MIB,
                component: false
            },
            "2 ГиБ против капа в 50 МиБ обязаны отказаться, а не предупреждаться"
        );
    }

    #[test]
    fn test_щедрый_компонент_не_отменяет_наш_кап() {
        // Компонент готов принять 5 ГиБ — наша память от этого не становится
        // больше: действует более тесная из двух границ.
        assert_eq!(
            upload_size_verdict(100 * MIB, Some(5120 * MIB), 50 * MIB),
            UploadSize::Refuse {
                limit: 50 * MIB,
                component: false
            },
            "наш кап строже — отказываем мы, и называем свой предел"
        );
    }

    #[test]
    fn test_тесный_лимит_компонента_побеждает() {
        assert_eq!(
            upload_size_verdict(20 * MIB, Some(10 * MIB), 50 * MIB),
            UploadSize::Refuse {
                limit: 10 * MIB,
                component: true
            },
            "сервер примет только 10 МиБ — слота на 20 МиБ не будет, и просить его поздно"
        );
    }

    #[test]
    fn test_файл_в_пределах_капа_разрешён() {
        assert_eq!(
            upload_size_verdict(4 * MIB, None, 50 * MIB),
            UploadSize::Allow,
            "законный файл не обязан получать отказ"
        );
    }

    #[test]
    fn test_нулевой_кап_означает_отказ_от_локальной_границы() {
        assert_eq!(
            upload_size_verdict(4096 * MIB, None, 0),
            UploadSize::Allow,
            "max_size = 0 обещает «без локального капа»"
        );
    }

    /// Размера достаточно из `metadata()`: файл ровно в разрешённых байтах, но
    /// их столько, что прочесть их — значит занять память. Если вердикт
    /// «отказ», команда не имеет права ничего читать и ничего слать.
    #[test]
    fn test_гигантский_файл_не_доходит_до_запроса_слота() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-big-").unwrap();
        let path = dir.path().join("гигант.bin");
        let file = std::fs::File::create(&path).unwrap();
        // Дыра вместо содержимого: логический размер 1 МиБ, на диске — ни байта.
        file.set_len(MIB).unwrap();

        let mut app = make_app();
        app.upload_cap = 64 * 1024;
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ft upload {}", path.display()),
            &mut app,
            &tx,
        );

        assert!(
            drain_commands(&mut rx).is_empty(),
            "файл сверх капа ушёл в запрос слота: {:?}",
            active_chat_log(&app)
        );
    }

    /// Отказ обязан называть и размер, и предел: «слишком большой» без чисел
    /// не объясняет, что поднимать — конфиг или сервер.
    #[test]
    fn test_отказ_называет_размер_и_предел() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-big-").unwrap();
        let path = dir.path().join("гигант.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MIB).unwrap();

        let mut app = make_app();
        app.upload_cap = 64 * 1024;
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(&format!("/ft upload {}", path.display()), &mut app, &tx);
        drain_commands(&mut rx);

        assert_log_contains(
            &app,
            "1 MiB",
        );
    }

    // ---- Ш6: `/ox` — подкоманды управления ключами ----

    /// `/ox fetch <jid>` обязан доехать до соединения: без запроса человек
    /// остаётся на «ключа нет», хотя на аккаунте собеседника он лежит.
    #[test]
    fn test_ox_fetch_отправляет_запрос_ключей() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox fetch alice@localhost", &mut app, &tx);
        let cmds = drain_commands(&mut rx);
        assert!(
            matches!(&cmds[..], [XmppCommand::FetchOxKeys(j)] if j.to_string() == "alice@localhost"),
            "ушёл не запрос ключей: {cmds:?}"
        );
    }

    /// Аккаунтный режим и персональное исключение — разные команды: иначе
    /// «always для одного» стёр бы режим аккаунта (или наоборот), а пользователь
    /// об этом узнал бы только по зашифрованному не вовремя сообщению.
    #[test]
    fn test_ox_encrypt_разводит_аккаунт_и_контакт() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox encrypt auto", &mut app, &tx);
        handle_command("/ox encrypt always bob@localhost", &mut app, &tx);
        handle_command("/ox encrypt reset bob@localhost", &mut app, &tx);
        let cmds = drain_commands(&mut rx);
        assert!(
            matches!(
                &cmds[..],
                [
                    XmppCommand::SetOxEncrypt(crate::config::OxEncryptMode::Auto),
                    XmppCommand::SetOxContactEncrypt { bare, mode: Some(crate::config::OxEncryptMode::Always) },
                    XmppCommand::SetOxContactEncrypt { bare: bare2, mode: None },
                ]
                if bare.to_string() == "bob@localhost" && bare2.to_string() == "bob@localhost"
            ),
            "режимы уехали не теми командами: {cmds:?}"
        );
    }

    /// `/ox encrypt` без аргумента — не ошибка, а «что сейчас включено»:
    /// команда ничего не шлёт и печатает текущий режим.
    #[test]
    fn test_ox_encrypt_без_аргумента_только_показывает_режим() {
        let mut app = make_app();
        app.ox_encrypt_mode = "auto".into();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox encrypt", &mut app, &tx);
        assert!(
            drain_commands(&mut rx).is_empty(),
            "показ режима не обязан ничего менять"
        );
        assert_log_contains(&app, "encrypt: auto");
    }

    /// Не-режим — отказ и НИКАКОЙ команды: молча понять «never» как `off`
    /// означало бы выключить шифрование из опечатки.
    #[test]
    fn test_ox_encrypt_не_режим_не_гадает() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox encrypt иногда", &mut app, &tx);
        assert!(
            drain_commands(&mut rx).is_empty(),
            "на неизвестный режим команда ушла в соединение"
        );
        assert_log_contains(&app, "нет такого режима");
    }

    /// Подкоманды, которым нужен адрес, не угадывают его: пустой аргумент —
    /// отказ, а не `TrustOxKey` над неизвестно чем.
    #[test]
    fn test_ox_подкоманды_требуют_адрес() {
        for line in ["/ox trust", "/ox forget", "/ox fetch", "/ox key", "/ox republish"] {
            let mut app = make_app();
            let (tx, mut rx) = mpsc::unbounded_channel();
            handle_command(line, &mut app, &tx);
            assert!(
                drain_commands(&mut rx).is_empty(),
                "{line} без адреса отправил команду"
            );
            assert_log_contains(&app, "нужен адрес");
        }
    }

    /// Мусорный адрес — отказ с именем аргумента: «не JID: ...» человек
    /// соотносит с тем, что набрал, а «внутренняя ошибка» — ни с чем.
    #[test]
    fn test_ox_мусорный_адрес_называется() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox trust 'не jid'", &mut app, &tx);
        assert!(drain_commands(&mut rx).is_empty());
        assert_log_contains(&app, "не JID");
    }

    /// Импорт читает файл на стороне TUI и отдаёт соединение содержимое:
    /// ключ приходит с диска, а не из ленты.
    #[test]
    fn test_ox_import_отдаёт_содержимое_файла() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-ox-").unwrap();
        let path = dir.path().join("alice.asc");
        // Ключ настоящий: на пути от файла к движку байты проходят
        // `normalize_public_armor`, который неключ больше не пропускает.
        let (fpr, armor) = crate::xep_0373::test_public_key();
        std::fs::write(&path, armor.as_bytes()).unwrap();

        let mut app = make_app();
        app.current_target = Some("alice@localhost".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(&format!("/ox import {}", path.display()), &mut app, &tx);
        let cmds = drain_commands(&mut rx);
        let armored = match &cmds[..] {
            [XmppCommand::ImportOxKey { to, armored }] => {
                assert_eq!(to.to_string(), "alice@localhost", "адрес взят не из чата");
                armored.clone()
            }
            other => panic!("импорт уехал не той командой: {other:?}"),
        };
        assert_eq!(
            crate::xep_0373::fingerprint_of_armored(&armored).ok().as_deref(),
            Some(fpr.as_str()),
            "ключ изменился в дороге"
        );
    }

    /// Файл сверх капа не читается вовсе: публичный ключ весит единицы KiB, а
    /// в этот аргумент человек по ошибке поставил дамп базы.
    #[test]
    fn test_ox_import_не_ест_гигантский_файл() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-ox-").unwrap();
        let path = dir.path().join("ключ.asc");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_OX_KEY_FILE + 1)
            .unwrap();

        let mut app = make_app();
        app.current_target = Some("alice@localhost".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(&format!("/ox import {}", path.display()), &mut app, &tx);
        assert!(
            drain_commands(&mut rx).is_empty(),
            "файл сверх капа ушёл в импорт"
        );
        assert_log_contains(&app, "единицы KiB");
    }

    /// Без адреса и вне чата импорт спрашивает, а не выбирает буфер сам:
    /// связка «адрес → ключ» неразрывна, и ошибка уехала бы в хранилище
    /// на годы.
    #[test]
    fn test_ox_import_без_адреса_спрашивает() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox import /nonexistent/ключ.asc", &mut app, &tx);
        assert!(
            drain_commands(&mut rx).is_empty(),
            "импорт без адреса ушёл в соединение"
        );
        assert_log_contains(&app, "не знаю, кому принадлежит ключ");
    }

    /// `/ox keys` ищет ключи в хранилище, а не в кэше подписей, и просит
    /// свежий снимок: чужой publish между запросами проходит молча.
    #[test]
    fn test_ox_keys_смотрит_в_хранилище_и_обновляет_зеркало() {
        let mut app = make_app();
        app.ox_active = true;
        app.ox_keystore_available = true;
        app.ox_contacts = vec![crate::xmpp::OxContact {
            jid: "alice@localhost".into(),
            fingerprint: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
            pending: None,
            first_seen: 0,
            last_seen: 0,
            trust: crate::xmpp::ox::OxTrust::Trusted,
            mode: "pep".into(),
        }];
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox keys", &mut app, &tx);
        assert!(
            matches!(drain_commands(&mut rx).first(), Some(XmppCommand::ListOxKeys)),
            "свежий снимок не запрошен"
        );
        assert_log_contains(&app, "alice@localhost");
    }

    /// Экспорт пишет armor на диск, а не в ленту: ключ нужен собеседнику вне
    /// полосы, а лента его не сохранит.
    #[test]
    fn test_ox_export_пишет_armor_на_диск() {
        let _env = crate::EnvGuard::lock();
        let config = tempfile::TempDir::with_prefix("xmpp-tui-cfg-").unwrap();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", config.path());

        let dir = crate::paths::openpgp_dir_in(config.path(), "test@example.org").unwrap();
        std::fs::create_dir_all(dir.join("keys")).unwrap();
        let fpr = "0123456789ABCDEF0123456789ABCDEF01234567";
        std::fs::write(dir.join("keys").join(format!("{fpr}.asc")), b"ARMOR").unwrap();

        let out = tempfile::TempDir::with_prefix("xmpp-tui-out-").unwrap();
        let out_path = out.path().join("alice.asc");

        let mut app = make_app();
        app.ox_contacts = vec![crate::xmpp::OxContact {
            jid: "alice@localhost".into(),
            fingerprint: fpr.into(),
            pending: None,
            first_seen: 0,
            last_seen: 0,
            trust: crate::xmpp::ox::OxTrust::Trusted,
            mode: "pep".into(),
        }];
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ox export alice@localhost {}", out_path.display()),
            &mut app,
            &tx,
        );

        match saved_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }

        assert_eq!(
            std::fs::read_to_string(&out_path).ok().as_deref(),
            Some("ARMOR"),
            "экспорт не записал броню, лог: {:?}",
            active_chat_log(&app)
        );
    }

    /// Неизвестная подкоманда отправляет к `/ox help`, а не молчит и не
    /// считает себя `/ox status`.
    #[test]
    fn test_ox_неизвестная_подкоманда_ведёт_к_справке() {
        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command("/ox перетри", &mut app, &tx);
        assert!(drain_commands(&mut rx).is_empty());
        assert_log_contains(&app, "/ox help");
    }

    /// Путь в кавычках — один аргумент (тот же токенизатор, что у `/upload`):
    /// без него `/ox import "my key.asc"` читал бы два несуществующих файла.
    #[test]
    fn test_ox_import_читает_путь_с_пробелом() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-ox-").unwrap();
        let path = dir.path().join("my key.asc");
        let (_fpr, armor) = crate::xep_0373::test_public_key();
        std::fs::write(&path, armor.as_bytes()).unwrap();

        let mut app = make_app();
        app.current_target = Some("alice@localhost".into());
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ox import '{}'", path.display()),
            &mut app,
            &tx,
        );
        let cmds = drain_commands(&mut rx);
        assert!(
            matches!(&cmds[..], [XmppCommand::ImportOxKey { armored, .. }]
                if armored.contains("BEGIN PGP PUBLIC KEY")),
            "путь с пробелом развалился, лог: {:?}",
            active_chat_log(&app)
        );
    }

    /// Флаги не имеют прописки: `--secret`/`--force` читаются с любой стороны
    /// от файла. При этом разбор не поддается на абсурд: `--force` без
    /// `--secret`, второй файл, неизвестный флаг — отказ с usage.
    #[test]
    fn test_parse_ox_флаги_импорта_и_экспорта() {
        assert!(
            matches!(
                parse_ox_sub("import --secret /tmp/ключ.asc"),
                OxSub::ImportSelfSecret { ref path, force: false }
                    if path == "/tmp/ключ.asc"
            ),
            "/ox import --secret <файл> не разбирается"
        );
        assert!(
            matches!(
                parse_ox_sub("import --force --secret /tmp/ключ.asc"),
                OxSub::ImportSelfSecret { force: true, .. }
            ),
            "порядок флагов сломал разбор"
        );
        assert!(
            matches!(
                parse_ox_sub("import /tmp/ключ.asc --secret --force"),
                OxSub::ImportSelfSecret { force: true, .. }
            ),
            "флаги после файла потерялись"
        );
        assert!(
            matches!(parse_ox_sub("import --force /tmp/x.asc"), OxSub::Bad(_)),
            "--force без --secret обязан отказывать"
        );
        assert!(
            matches!(parse_ox_sub("import --secret a.asc b.asc"), OxSub::Bad(_)),
            "с --секретом второй файл лишний"
        );
        assert!(
            matches!(parse_ox_sub("import --шмальга a.asc"), OxSub::Bad(_)),
            "неизвестный флаг проглочен молча"
        );

        assert!(
            matches!(
                parse_ox_sub("export --secret /tmp/выйдет.asc"),
                OxSub::ExportSelf { ref path, secret: true }
                    if path == "/tmp/выйдет.asc"
            ),
            "/ox export --secret <файл> не разбирается"
        );
        assert!(
            matches!(parse_ox_sub("export --self out.asc"), OxSub::ExportSelf { secret: false, .. }),
            "--self обязан выносить публичный"
        );
        assert!(
            matches!(parse_ox_sub("export --self alice@x.org out.asc"), OxSub::Bad(_)),
            "своего ключа адресом не зовут"
        );
        // Старые пути не двинулись.
        assert!(
            matches!(parse_ox_sub("import alice.asc alice@localhost"), OxSub::Import { .. }),
            "импорт контакта развалился"
        );
        assert!(
            matches!(parse_ox_sub("export alice@localhost alice.asc"), OxSub::Export { .. }),
            "экспорт контакта развалился"
        );
    }

    /// `/ox export --secret` выписывает секретку под 0600, `--self` —
    /// публичный ключ; оба читаются бронёй, лента объясняет риски.
    #[test]
    fn test_ox_export_self_пишет_секретку_и_публичный() {
        let _env = crate::EnvGuard::lock();
        let config = tempfile::TempDir::with_prefix("xmpp-tui-cfg-").unwrap();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", config.path());

        let mut app = make_app();
        let dir = crate::paths::openpgp_dir_in(config.path(), &app.jid).expect("каталог ключей");
        {
            let mut mgr =
                crate::xep_0373::OxManager::open_at(&dir).expect("менеджер");
            mgr.generate_key().expect("ключ");
        }
        let out = tempfile::TempDir::with_prefix("xmpp-tui-out-").unwrap();
        let sec_path = out.path().join("секрет.asc");
        let pub_path = out.path().join("публичный.asc");
        let (tx, _rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ox export --secret {}", sec_path.display()),
            &mut app,
            &tx,
        );
        handle_command(
            &format!("/ox export --self {}", pub_path.display()),
            &mut app,
            &tx,
        );

        match saved_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }

        let sec = std::fs::read_to_string(&sec_path)
            .expect("секретка не выписана");
        assert!(
            sec.starts_with("-----BEGIN PGP PRIVATE KEY BLOCK"),
            "под видом секретки выехало: {sec:.50}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&sec_path).expect("метаданные").permissions().mode() & 0o777,
                0o600,
                "секретка выписана наружу"
            );
        }
        assert!(
            std::fs::read_to_string(&pub_path)
                .expect("публичный не выписан")
                .starts_with("-----BEGIN PGP PUBLIC KEY BLOCK"),
            "не публичный ключ"
        );
        assert_log_contains(&app, "берегите от чужих глаз");
    }

    /// `/ox import --secret` не проверяет ключ в UI — байты и флаг `--force`
    /// уезжают движку, где живёт менеджер. Проверка на глаз (кап файла)
    /// остаётся здесь: гигабайтный дамп не должен уходить в канал.
    #[test]
    fn test_ox_import_self_шлёт_байты_и_force() {
        let dir = tempfile::TempDir::with_prefix("xmpp-tui-ox-").unwrap();
        let path = dir.path().join("secret.asc");
        std::fs::write(&path, b"-----BEGIN PGP PRIVATE KEY BLOCK-----\nxyz\n").unwrap();

        let mut app = make_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ox import --secret --force '{}'", path.display()),
            &mut app,
            &tx,
        );
        match &drain_commands(&mut rx)[..] {
            [XmppCommand::ImportOxSecretKey { bytes, force }] => {
                assert!(
                    bytes.starts_with(b"-----BEGIN PGP PRIVATE"),
                    "байты подменились: {bytes:?}"
                );
                assert!(force, "--force потерялся в дороге");
            }
            other => panic!("импорт секретки уехал не той командой: {other:?}"),
        }
        assert_log_contains(&app, "импортирую свой секретный ключ");

        // Кап действует и здесь: файл-монстр не уезжает в канал.
        let big = dir.path().join("дамп.bin");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_OX_KEY_FILE + 1)
            .unwrap();
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        handle_command(
            &format!("/ox import --secret {}", big.display()),
            &mut app,
            &tx2,
        );
        assert!(
            drain_commands(&mut rx2).is_empty(),
            "секретка сверх капа ушла движку"
        );
        assert_log_contains(&app, "единицы KiB");
    }
}
