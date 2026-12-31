//! Обработка событий XMPP: диспетчер событий, набор текста, проверка орфографии.
//!
//! Подмодуль `app`: содержит `handle_xmpp_event`, `on_typed`, `is_typing`,
//! `update_spell_highlights` и вспомогательный метод `presence_of`.
//! Выделено из `app/mod.rs` в ходе рефакторинга.

use super::*;
use crate::mam::MamEvent;
use crate::xep_0441::ArchiveDecision;
use crate::xmpp::{util::presence_type_name, XmppCommand, XmppEvent};
use std::time::Instant;
use tokio::sync::mpsc;

impl App {
    /// Выкладывает результат `/search` в его буфер.
    ///
    /// Вынесено из ветки [`XmppEvent::SearchResult`]: тем же кодом ответ рисует
    /// и движок (когда соединение есть), и сам TUI (когда его нет, а запрос
    /// идёт только в локальный SQLite — см. ветку `/search` в `commands.rs`).
    /// Держать это в двух местах означало бы «офлайн — другая выкладка».
    pub(crate) fn render_search_results(
        &mut self,
        status_idx: usize,
        query: Option<String>,
        items: Vec<crate::history::SearchResultItem>,
        lines: Vec<String>,
    ) {
        let idx = match &query {
            Some(q) => self.search_buffer_for(q),
            None => status_idx,
        };

        if !items.is_empty() {
            // Группируем по jid_remote, сохраняя хронологический порядок
            let mut groups: std::collections::BTreeMap<
                String,
                Vec<&crate::history::SearchResultItem>,
            > = std::collections::BTreeMap::new();
            for item in &items {
                groups.entry(item.jid_remote.clone()).or_default().push(item);
            }

            let mut output_lines: Vec<String> = Vec::new();
            let query_str = query.as_deref().unwrap_or("?");
            output_lines.push(format!(
                "🔍 Search results for '{query_str}' ({}):",
                items.len()
            ));
            output_lines.push(String::new());

            let total_groups = groups.len();
            for (gidx, (jid, group_items)) in groups.iter().enumerate() {
                output_lines.push(format!("── {} ({}) ──", jid, group_items.len()));
                for item in group_items {
                    // Контекст до
                    for ctx in &item.context_before {
                        output_lines.push(ctx.clone());
                    }
                    // Совпадение
                    output_lines.push(self.search_line(item));
                    // Контекст после
                    for ctx in &item.context_after {
                        output_lines.push(ctx.clone());
                    }
                    // Пустая строка между результатами (кроме последнего в группе)
                    output_lines.push(String::new());
                }
                // Пустая строка между группами
                if gidx + 1 < total_groups {
                    output_lines.push(String::new());
                }
            }

            let buf = &mut self.buffers.buffers[idx];
            buf.clear_lines();
            for line in output_lines {
                buf.push(line);
            }
            self.search_result_items.insert(idx, items);
        } else if !lines.is_empty() {
            // Текстовые строки (MAM-ошибки с query: None идут в статус-буфер)
            for line in &lines {
                self.buffers.push_message(idx, line.clone());
            }
        } else if query.is_some() {
            // Пустой ответ обязан вытеснить «Searching…» из `/search`: без этой
            // ветки буфер навечно оставался с обещанием искать — ни ответа, ни
            // честного «ничего», и непонятно, работает поиск или завис.
            let buf = &mut self.buffers.buffers[idx];
            buf.clear_lines();
            buf.push(format!(
                "🔍 По запросу '{}' ничего не найдено.",
                query.as_deref().unwrap_or("?")
            ));
        }
    }
}

impl App {
    /// Состояние контакта по совокупности его живых ресурсов.
    ///
    /// Строку ростера рисует самое настойчивое из состояний живых ресурсов
    /// (см. порядок [`RosterPresence`]): ушёл телефон — на строке остаётся
    /// то, что сказал десктоп, а не `Offline`, как было раньше (уход любого
    /// девайса ронял контакт в офлайн до следующего стэнза). Голый
    /// `unavailable` — «недоступен весь контакт» (RFC 6121 §4.4), снимает
    /// ресурсы разом. `Dnd` одного девайса перекрывает `Online` другого, а
    /// когда этот девайс уходит — строка возвращается к оставшимся, а не
    /// гаснет.
    fn presence_of(
        &mut self,
        bare: &str,
        resource: &str,
        station: RosterPresence,
        status: Option<&str>,
        offline: bool,
    ) -> RosterPresence {
        // Ключ — нормализованный голый JID, тот же, что у строки ростера: с
        // `Alice@example.org` presence завёл бы ресурсы под одним регистром, а
        // заголовок чата спрашивал бы их под другим и не нашёл бы ничего.
        let live = self.contact_resources.entry(bare.to_string()).or_default();
        if resource.is_empty() {
            live.clear();
        } else {
            live.retain(|r| r.name != resource);
        }
        if !offline {
            live.push(ContactResource {
                name: resource.to_string(),
                show: station,
                status: status.map(str::to_string),
            });
        }
        live.iter()
            .map(|r| r.show)
            .max()
            .unwrap_or(RosterPresence::Offline)
    }

    /// Попросить у соединения свежий снимок хранилища ключей. Операции,
    /// меняющие связку «контакт → ключ» (`trust`, `forget`, импорт), зовут её
    /// сразу: `/ox keys` читает локальное зеркало, и врать оно обязано
    /// ровно столько, сколько живёт запрос, — не дольше.
    pub fn refresh_ox_store(&mut self) {
        if let Some(tx) = self.cmd_tx.as_ref() {
            let _ = tx.send(crate::xmpp::XmppCommand::ListOxKeys);
        }
    }

    pub fn handle_xmpp_event(&mut self, mut event: XmppEvent) {
        // Единственная точка, где удалённые данные становятся показуемым
        // текстом: вычистить надо здесь, иначе в буфере, в базе и в
        // уведомлении осядет одно, а на экране — другое (`crate::scrub`, F3).
        crate::scrub::scrub_event(&mut event);
        let status_idx = 0; // Status buffer is always first
        match event {
            XmppEvent::Connected { jid } => {
                self.connected = true;
                self.tofu_challenge = None; // TOFU resolved
                self.buffers
                    .push_message(status_idx, format!("✓ Connected as {jid}"));
                // Снимок хранилища ключей просим сразу: `/ox keys` и `/ox`
                // читают локальное зеркало, а зеркало до этого запроса пустое
                // — и врало бы «ключей нет» ровно тогда, когда они есть.
                self.refresh_ox_store();
            }
            XmppEvent::Disconnected(reason) => {
                self.connected = false;
                self.tofu_challenge = None; // TOFU cancelled
                // Проводной обход (П.20) живёт внутри соединения: XMPP-задача
                // заводит реестр заново на каждый коннект, и после обрыва на
                // проводе не осталось ни одного автомата. Оставь App за собой
                // старые ключи — и она до конца жизни глушила бы продолжения
                // движка по этим контактам.
                self.mam_walks.clear();
                self.buffers.push_message(status_idx, format!("✗ {reason}"));
            }
            XmppEvent::Message(msg, from, stamp) => {
                // `type='error'` — отказ на станцию, которую мы послали ранее
                // (RFC 6121 §5.2.2), а не реплика, и разбирать его надо до
                // тела: сервер вправе вернуть исходный XML (RFC 6120 §8.3.2 —
                // «OPTIONAL to include sender XML here»), то есть наше же
                // `<body/>`. Молчало бы про него — и собственный текст уехал
                // бы в чат как высказывание собеседника.
                if msg.type_ == xmpp_parsers::message::MessageType::Error {
                    let ts = self.now_formatted();
                    self.buffers.push_message(
                        status_idx,
                        format!(
                            "[{ts}] ⚠ {from} refused our message — {}",
                            message_error_text(&msg)
                        ),
                    );
                    return;
                }
                // Станция без `<body/>` — не реплика. Отказ на отправленное
                // сообщение (RFC 6121 §5.2.2: `type='error'` — ответ на ранее
                // посланную станцию, с обязательным `<error/>`; RFC 6120
                // §8.3.2: исходный XML ребёнка возвращать необязательно, вот
                // `<body/>` тут и не бывает) приходит именно такой станцией,
                // а `unwrap_or("")` читал отсутствие тела как
                // пустое: в буфер уходила строка `[21:03] <alice@example.org> `,
                // а `get_or_create_chat` заводил вкладку разговора, в котором
                // собеседник не сказал ничего. Пустое `<body></body>` — другое
                // дело: тело у станции есть, просто оно пустое.
                // get_best_body учитывает xml:lang на <body/> (иначе тело
                // с <body xml:lang='en'> не находится через bodies.get("")).
                let Some((_lang, body)) = msg.get_best_body(vec![]) else {
                    tracing::debug!("Сообщение от {from} без <body/> — показываем нечего");
                    return;
                };
                if body.is_empty() {
                    tracing::debug!("Сообщение от {from} с пустым телом — показываем нечего");
                    return;
                }
                // `type='groupchat'` — реплика комнаты: личное в MUC идёт
                // `type='chat'` (XEP-0045 §7.4, §7.5). Оставь её здесь — и
                // `conversation_key` на адресе `room@conf/ник` заведёт
                // персональную вкладку, то есть второй буфер одной комнаты.
                if msg.type_ == xmpp_parsers::message::MessageType::Groupchat {
                    let (room, nick) = crate::xmpp::split_muc_from(&from);
                    let body = body.to_string();
                    self.handle_xmpp_event(XmppEvent::RoomMessage { room, nick, body, stamp });
                    return;
                }
                let ts = stamp
                    .map(|s| self.format_stamp(s))
                    .unwrap_or_else(|| self.now_formatted());
                let prefix = if stamp.is_some() { BACKFILL_MARK } else { "" };
                // OX-статус сообщения: 🔑 для подписанных, ⚠ для невалидных
                let bare_from = crate::xmpp::bare_key(&from.to_string());
                let ox_prefix = if self.ox_active {
                    match self.ox_sig_status.get(&bare_from) {
                        Some(true) => "🔑 ",
                        Some(false) => "⚠ ",
                        None => "",
                    }
                } else {
                    ""
                };
                let line = format!("[{ts}] {prefix}{ox_prefix}<{from}> {body}");

                // Буфер — по ключу разговора: голый JID контакта (иначе каждый
                // ресурс — `.../телефон`, `.../десктоп` — заводил бы вкладку),
                // но полный JID участника комнаты: личное (XEP-0045 §7.5).
                // История не разъезжается: `store_message` нормализует ключ сам.
                let key = conversation_key(&self.buffers, &from);
                // П.6: живая реплика того, кого нет в ростере, не заводит
                // вкладку чата — она ждёт в списке незнакомцев (опция
                // `[ui] strangers_tab`). Решение принимает чистая
                // `incoming_route`, здесь только данные для неё: ростер ключуется
                // нормализованным голым JID, «чат открыт» — наличие буфера с
                // этим ключом, «свой» — совпадение голого JID с нашим.
                let has_open_buffer = self.buffers.find_by_jid(&key).is_some();
                let route = crate::strangers::incoming_route(
                    self.roster.contains_key(&roster_key(&bare_from)),
                    has_open_buffer,
                    bare_from == crate::xmpp::bare_key(&self.jid.clone()),
                    stamp.is_some(),
                    // Пока сервер не принёс ростер, пустой список контактов
                    // ничего не значит: незваных не отличить от ещё не
                    // дождавшихся.
                    self.strangers_enabled && self.roster_ready,
                );
                if route == crate::strangers::Route::Strangers {
                    self.park_stranger(&key, body.as_str());
                    // Тост остаётся: сообщение не стало менее настоящими от
                    // того, что вкладка под него не завелась.
                    let nick = crate::strangers::nick_of(&key);
                    if let Some((title, text)) = self.personal_notification(&nick, body, false) {
                        notify_osc777(&title, &text);
                    }
                    return;
                }
                // Архивная страница разговора, который никто не открывал: строки
                // уже лежат в SQLite — их пишет воркер соединения до того, как
                // станция доходит сюда. Заводить вкладку ради них значит плодить
                // её из `/mam --all` по всем контактам подряд (живой прогон П.9).
                // Молча выбрасывать тоже нельзя: движок ведёт по штампам пагинацию
                // и доказывает пустоту интервалов, поэтому `note_message_arrived`
                // остаётся, а буфер — нет. Живые реплики (`stamp == None`) правило
                // не касается; под него попадают и доставленные с `<delay/>`
                // сообщения из офлайн-храна — они того же сорта: были сохранены
                // сервером, а не сказаны сейчас.
                if stamp.is_some() && !has_open_buffer {
                    // Bookkeeping движка обязана остаться: `note_message_arrived`
                    // кормит forward-fill, `clear_exhausted` снимает флаг «архив
                    // исчерпан» — без него закрытый разговор застрял бы в этом
                    // состоянии, хотя сервер ему только что ответил.
                    if let Some(ts_i) = stamp {
                        self.mam_engine.note_message_arrived(&key, Some(ts_i));
                    }
                    self.mam_engine.clear_exhausted(&key);
                    tracing::debug!(
                        "MAM: «{body}» от {bare_from} в базе, вкладку не заводим"
                    );
                    return;
                }
                let buf_idx = self.buffers.get_or_create_chat(&key);
                self.load_history_if_empty(buf_idx);
                // Архивные (MAM/carbon) — по метке, живые — в конец.
                // Forward-fill сообщения тоже вставляем по метке: find_insert_pos
                // сохраняет хронологию, специальный prepend не нужен.
                if let Some(ts_i) = stamp {
                    // Дедуп: проверяем, нет ли уже в буфере сообщения
                    // от того же отправителя с тем же телом (MAM vs SQLite).
                    let dup = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.messages.iter().any(|m| {
                            line_to_message_key(m)
                                .is_some_and(|(b, bod)| b == bare_from && bod == *body)
                        })
                    };
                    // Отмечаем получение сообщения для forward-fill (если
                    // активно) и заводим штамп страницы: по нему движок
                    // докажет пустоту интервала над страницей. Движок кормим
                    // и на дубле — вернуться раньше значило объявить пустым
                    // интервал, на который сервер как раз ответил.
                    self.mam_engine.note_message_arrived(&key, Some(ts_i));
                    self.mam_engine.clear_exhausted(&key);
                    if dup {
                        tracing::debug!("MAM dedup: пропускаем «{body}» от {bare_from}");
                        return;
                    }
                    // MAM/carbon: вставляем по метке, сохраняя хронологию.
                    // Обновляем oldest_stamp до вставки — find_insert_pos
                    // опирается на stamps соседних сообщений, а oldest_stamp
                    // нужен для пагинации (не влияет на позицию).
                    {
                        let buf = &mut self.buffers.buffers[buf_idx];
                        if buf.oldest_stamp.is_none_or(|old| ts_i < old) {
                            buf.oldest_stamp = Some(ts_i);
                        }
                    }
                    let pos = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.find_insert_pos(ts_i)
                    };
                    let buf = &mut self.buffers.buffers[buf_idx];
                    buf.insert_at(pos, line, Some(ts_i));
                    // Токен эха: если та же реплика сейчас придёт и живой
                    // станцией (гонка офлайн-храна), она встанет на этот слот.
                    // Штамп строки обязателен: без него токен переживал
                    // раскопку старого архива и проглатывал законное
                    // повторение тех же слов минутой позже (p30: MAM выгрузил
                    // старый `p30живой`, а живая реплика с тем же телом была
                    // уничтожена токеном). Годен окно́ гонки, не больше.
                    self.backfill_echo.push_back((key.clone(), body.clone(), ts_i));
                    while self.backfill_echo.len() > 256 {
                        self.backfill_echo.pop_front();
                    }
                    // Сервер прислал архив — снимаем флаг исчерпания.
                    self.mam_engine.clear_exhausted(&key);
                } else {
                    // Живое сообщение: push в конец. Гонку «архив успел
                    // раньше» (офлайн-хран приходит с `<delay/>` раньше живой
                    // доставки, п.9 запроса) решает эхо-токен: живая станция,
                    // совпадающая со СВЕЖЕЙ архивной строкой, — повтор той же
                    // реплики, токен расходуется один раз. «Свежей» — значит
                    // из окна гонки (3 мин): архивная выгрузка старого тела не
                    // вправе проглотить законное повторение тех же слов сегодня.
                    // Живые повторы без токенa не режем: дважды сказать «ok» —
                    // законно.
                    let now_sec = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    if let Some(pos) = self.backfill_echo.iter().position(|(k, b, ts)| {
                        *k == key && *b == *body && (now_sec - ts).abs() <= 180
                    }) {
                        self.backfill_echo.remove(pos);
                        tracing::debug!("live dedup: «{body}» от {bare_from} уже стоит из архива");
                        return;
                    }
                    self.buffers.push_message(buf_idx, line);
                    // Снимаем exhausted: появилось новое живое сообщение,
                    // при следующей активации проверим MAM.
                    self.mam_engine.clear_exhausted(&key);
                }
                // --- diagnostic MAM stamp (только лог) ---
                if stamp.is_some() {
                    tracing::info!("MAM msg: key='{key}' buf={buf_idx} from='{from}' body='{body}' stamp={stamp:?}");
                }

                // Тост, если терминал не в фокусе и сообщение живое (не
                // MAM/Carbon-архив). Решение о тосте — в `app::notify`: там же
                // живёт выключатель, которого раньше это условие не видело.
                {
                    let from_str = from.to_string();
                    let nick = from.node().map(|n| n.as_ref()).unwrap_or(&from_str);
                    if let Some((title, text)) =
                        self.personal_notification(nick, body, stamp.is_some())
                    {
                        notify_osc777(&title, &text);
                    }
                }
            }
            XmppEvent::OwnMessage { peer, body, stamp } => {
                tracing::debug!(
                    "OwnMessage: peer={peer} stamp={stamp:?} body_len={} key={}",
                    body.len(),
                    conversation_key(&self.buffers, &peer),
                );
                // Собственное сообщение прилетело второй дорогой (carbon
                // `<sent/>` или выгрузка из MAM). Локально оно уже набрано, но
                // в окно доставки могло не попасть — кладём в тот же буфер.
                let ts = stamp
                    .map(|s| self.format_stamp(s))
                    .unwrap_or_else(|| self.now_formatted());
                if body.is_empty() {
                    tracing::debug!("Carbon/MAM с пустым телом — показываем нечего");
                    return;
                }
                let prefix = if stamp.is_some() { BACKFILL_MARK } else { "" };
                // Собственные сообщения всегда подписаны, если OX активен
                let ox_prefix = if self.ox_active { "🔑 " } else { "" };
                let line = format!("[{ts}] {prefix}{ox_prefix}<me> {body}");
                let key = conversation_key(&self.buffers, &peer);
                // То же правило, что в ветке `Message`: архивная копия разговора,
                // который не открыт, уже лежит в SQLite — вкладку ради неё не
                // заводим. Живой carbon (`stamp == None`) по-прежнему рисует себя:
                // это настоящее событие текущей сессии, а не страница архива.
                if stamp.is_some() && self.buffers.find_by_jid(&key).is_none() {
                    // Состояние движка — как в ветке `Message`: копия уже лежит в
                    // SQLite, вкладку не заводим, но флаг исчерпания снимаем.
                    self.mam_engine.note_message_arrived(&key, None);
                    self.mam_engine.clear_exhausted(&key);
                    tracing::debug!("OwnMessage: {peer} — копия в базе, вкладку не заводим");
                    return;
                }
                let buf_idx = self.buffers.get_or_create_chat(&key);
                // Буфер могла завести именно эта копия: до SQLite по этой дороге
                // никто не доходил, и локальный хвост — сообщения, написанные до
                // перезапуска, — оставался бы невидим до первого клика по вкладке
                // (`activate_buffer`). В ветке `Message` этот же вызов стоит
                // давно, `OwnMessage` от него отставал.
                self.load_history_if_empty(buf_idx);
                let pre_len = self.buffers.buffers[buf_idx].messages.len();
                // Forward-fill сообщения тоже вставляем по метке — find_insert_pos
                // сохраняет хронологию.
                if let Some(ts_i) = stamp {
                    // Дедуп carbon/MAM: если такое же тело от <me> уже есть — пропускаем.
                    {
                        let buf = &self.buffers.buffers[buf_idx];
                        if buf.messages.iter().any(|m| {
                            line_to_message_key(m)
                                .is_some_and(|(b, bod)| b == "me" && bod == body)
                        }) {
                            tracing::debug!("OwnMessage dedup: пропускаем «{body}»");
                            return;
                        }
                    }
                    // Отмечаем получение сообщения для forward-fill (если
                    // активно). Штамп не передаём: carbon-реплика своей
                    // строки — не строка MAM-страницы, доказательством
                    // пустоты интервала она не является.
                    self.mam_engine.note_message_arrived(&key, None);
                    // MAM/carbon: вставляем по метке, сохраняя хронологию.
                    // Carbon пришёл сейчас (а не в момент stamp), но
                    // хронологический порядок важнее — иначе MAM-сообщения
                    // после загрузки SQLite оказываются после свежих строк.
                    let pos = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.find_insert_pos(ts_i)
                    };
                    let buf = &mut self.buffers.buffers[buf_idx];
                    buf.insert_at(pos, line, Some(ts_i));
                    self.mam_engine.clear_exhausted(&key);
                } else {
                    // Живое сообщение: push в конец.
                    self.buffers.push_message(buf_idx, line);
                    // Снимаем exhausted: появилось новое живое сообщение,
                    // при следующей активации проверим MAM.
                    self.mam_engine.clear_exhausted(&key);
                }
                let post_len = self.buffers.buffers[buf_idx].messages.len();
                tracing::debug!(
                    "OwnMessage: buf={buf_idx} pre_len={pre_len} -> post_len={post_len} scroll={} active={}",
                    self.buffers.buffers[buf_idx].scroll,
                    self.buffers.active,
                );
                // Обновляем oldest_stamp и mam_exhausted (если есть stamp).
                if let Some(ts_i) = stamp {
                    let buf = &mut self.buffers.buffers[buf_idx];
                    if buf.oldest_stamp.is_none_or(|old| ts_i < old) {
                        buf.oldest_stamp = Some(ts_i);
                    }
                    self.mam_engine.clear_exhausted(&key);
                }
                // Нотификация не нужна: это собственная реплика.
            }
            XmppEvent::Presence(pres, from) => {
                // О доступности говорят только `available` (без `@type`) и
                // `unavailable`, плюс отписка по подписке — она значит «больше
                // Presence не придёт». `error` — отказ на станцию, которую мы
                // сами послали (RFC 6121 §4.7.1: «an error has occurred
                // regarding processing of a previously sent presence stanza»),
                // обрабатывать её как присутствие не из чего; `probe`,
                // `subscribe`, `subscribed` — служебный обмен подпиской. Раньше
                // все четверо попадали в ветку «онлайн»: отказ конфликта ников
                // рисовал в ростере живую комнату, а `subscribe` возвращал из
                // мёртвых контакт, ушедший час назад.
                if !matches!(
                    pres.type_,
                    xmpp_parsers::presence::Type::None
                        | xmpp_parsers::presence::Type::Unavailable
                        | xmpp_parsers::presence::Type::Unsubscribed
                        | xmpp_parsers::presence::Type::Unsubscribe
                ) {
                    let ts = self.now_formatted();
                    let line = if pres.type_ == xmpp_parsers::presence::Type::Error {
                        format!(
                            "[{ts}] ⚠ {from} refused our presence — {}",
                            presence_error_text(&pres)
                        )
                    } else {
                        format!(
                            "[{ts}] {from} sent presence `{}`",
                            presence_type_name(&pres.type_)
                        )
                    };
                    self.buffers.push_message(status_idx, line);
                    return;
                }
                // `type="unavailable"` (и отписка по подписке) — контакт ушёл;
                // `show` в такой станзе не при чём.
                let offline = matches!(
                    pres.type_,
                    xmpp_parsers::presence::Type::Unavailable
                        | xmpp_parsers::presence::Type::Unsubscribed
                        | xmpp_parsers::presence::Type::Unsubscribe
                );
                // Без узла в JID остаётся только домен — иначе все сервера сворачиваются в «?».
                let nick = from
                    .node()
                    .map(|n| n.as_ref().to_string())
                    .unwrap_or_else(|| from.domain().to_string());
                // Доступность этой станции — до агрегации по живым ресурсам:
                // журнал описывает приехавший `<presence/>`, а не суммарный
                // статус контакта (тот уедет в ростер).
                let shown = if offline {
                    RosterPresence::Offline
                } else {
                    match pres.show {
                        Some(xmpp_parsers::presence::Show::Away) => RosterPresence::Away,
                        Some(xmpp_parsers::presence::Show::Dnd) => RosterPresence::Dnd,
                        Some(xmpp_parsers::presence::Show::Xa) => RosterPresence::Xa,
                        _ => RosterPresence::Online,
                    }
                };
                // Ростер ключуется по голому JID: presence приходит с ресурсом
                // (`contact@example.org/телефон`), и по полному JID на каждый
                // девайс контакта заводилась бы своя строка ростера. В лог
                // строка уходит полным JID — там ресурс как раз интересен.
                let bare = from.to_bare().to_string();
                let nbare = roster_key(&bare);
                let resource = from.resource().map_or("", |r| r.as_str());
                // Текст `<status/>` берётся для языка по умолчанию; станция без
                // него снимает прежний текст этого ресурса (RFC 6121 §4.7.2
                // заменяет availability-state ресурса целиком), так что `None`
                // здесь — «человек молчит», а не «данных не было».
                let status_text = pres
                    .statuses
                    .get(&xmpp_parsers::message::Lang::default())
                    .or_else(|| pres.statuses.values().next())
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let presence =
                    self.presence_of(&nbare, resource, shown, status_text, offline);
                tracing::debug!(
                    "presence: bare={bare}, resource={resource}, type={:?}, show={:?}, \
                     offline={offline}, aggregated={presence:?}, roster_len={}",
                    pres.type_,
                    pres.show,
                    self.roster.len(),
                );
                // Настроение приехало внутри presence (XEP-0107), а `unavailable`
                // закрывает доступность — и всё, что в ней висело. `contact_moods`
                // пополнялся и никогда не пустел, поэтому `🎭happy` стояло в
                // ростере рядом с серым значком ушедшего контакта до следующего
                // настроения, которого могло не случиться. Отпускает по
                // агрегату: живой девайс держит настроение, даже если телефон,
                // приславший его, уже отвалился.
                if presence == RosterPresence::Offline {
                    self.contact_moods.remove(&nbare);
                }
                // Определяем отображаемое имя: roster_name > JID node
                // Логируем ключи для отладки — удалить после фикса
                tracing::debug!(
                    "presence: bare='{bare}' nbare='{nbare}' existing={} roster_keys={:?}",
                    self.roster.contains_key(&nbare),
                    self.roster
                        .keys()
                        .map(|k| k.as_str())
                        .collect::<Vec<&str>>()
                );
                let display_name = {
                    let existing = self.roster.get(&nbare);
                    match existing.and_then(|e| e.roster_name.as_ref()) {
                        Some(name) => name.clone(),
                        None => nick.clone(),
                    }
                };
                let entry = RosterEntry {
                    display: format!("{}{}", presence_icon(presence), display_name),
                    jid: nbare.clone(),
                    presence,
                    groups: Vec::new(),
                    roster_name: None, // будет обновлено при Roster IQ
                };

                // Обновить существующую запись или добавить новую
                if let Some(existing) = self.roster.get_mut(&nbare) {
                    tracing::debug!(
                        "presence FOUND nbare='{nbare}': old presence={:?} display='{}'",
                        existing.presence,
                        existing.display
                    );
                    existing.display = entry.display;
                    existing.presence = entry.presence;
                    tracing::debug!(
                        "presence UPDATE nbare='{nbare}': new presence={:?} display='{}'",
                        existing.presence,
                        existing.display
                    );
                    // roster_name, groups не затираем — они приходят из Roster IQ
                } else {
                    tracing::debug!("presence NOT FOUND nbare='{nbare}' — вставляем новую запись");
                    self.roster.insert(nbare.clone(), entry);
                }

                let ts = self.now_formatted();
                // Доступность называется словом, как в `/whois`: `Debug`
                // перечисления печатал `Dnd` и `Xa`, и в журнале это не читал
                // никто, кроме того, кто эти варианты придумал. Текст `<status/>`
                // сюда не попадал никогда — строка обрывалась на типе, а
                // сообщение человека искали именно здесь, в момент, когда станция
                // его привезла (в заголовке чата оно живёт, пока активно, а
                // журнал — единственное место, где видно, ЧТО именно менялось).
                let show_str = if offline {
                    "unavailable"
                } else {
                    presence_word(shown)
                };
                let line = match status_text {
                    Some(text) => format!("[{ts}] {from} is {show_str} — {text}"),
                    None => format!("[{ts}] {from} is {show_str}"),
                };
                self.buffers.push_message(status_idx, line);
            }
            XmppEvent::StanzaLogged { stanza } => {
                // Индекс считаем по виду, а не помним литералом: `/close`
                // сдвигает индексы всех вкладок правее себя, и один раз
                // сдвинутый номер начал бы писать станции в чужой буфер.
                let Some(idx) = self
                    .buffers
                    .buffers
                    .iter()
                    .position(|b| b.kind == crate::buffer::BufferKind::Debug)
                else {
                    return;
                };
                // `push_notice`, а не `push_message`: журнал технический. Как
                // сообщение он получил бы непрочитанное, а поток станций забил
                // бы счётчик вкладки и hotlist за пару секунд.
                self.buffers.buffers[idx].push_notice(format!("← {stanza}"));
            }
            XmppEvent::Error(err) => {
                self.buffers.push_message(status_idx, format!("⚠ {err}"));
            }
            XmppEvent::TofuChallenge { host, fingerprint } => {
                self.tofu_challenge = Some((host.clone(), fingerprint.clone()));
                self.buffers.push_message(
                    status_idx,
                    format!("┌─ ◒ TOFU: New TLS certificate for {host}"),
                );
                self.buffers
                    .push_message(status_idx, format!("│ Fingerprint: {fingerprint}"));
                self.buffers.push_message(
                    status_idx,
                    "└─ Press [y] to accept, [n] to reject, [Esc] to skip".to_string(),
                );
            }
            XmppEvent::Iq(_) => {
                tracing::debug!("IQ event received (handled by xmpp core)");
            }
            XmppEvent::RoomMessage {
                room,
                nick,
                body,
                stamp,
            } => {
                if body.is_empty() {
                    tracing::debug!("Комнатное сообщение с пустым телом — показываем нечего");
                    return;
                }
                let ts = match stamp {
                    Some(s) => self.format_stamp(s),
                    None => self.now_formatted(),
                };
                let prefix = if stamp.is_some() { BACKFILL_MARK } else { "" };
                let line = format!("[{ts}] {prefix}[{room}] <{nick}> {body}");
                // groupchat-сообщение бывает только из комнаты: буфер обязан
                // быть Muc, иначе `/occupants` не узнает её от 1-на-1 чата.
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);

                if let Some(ts_i) = stamp {
                    // Дедуп на уровне буфера: `mam_engine.room_message_is_new`
                    // помнит id только в пределах архивного окна и молчит, если
                    // `log_muc` выключен, — а станза с тем же `<result-id>`
                    // приходит снова на каждой переподключении/перемотке. Без
                    // проверки комната заполнялась копиями. Сравнение строго по
                    // (ник, тело, штамп): повторить ту же фразу человек вправе,
                    // у неё будет другая метка.
                    let dup = {
                        let buf = &self.buffers.buffers[buf_idx];
                        let sender = crate::xmpp::bare_key(&nick);
                        buf.messages.iter().enumerate().any(|(i, m)| {
                            buf.stamps.get(i).copied().flatten() == Some(ts_i)
                                && crate::ui::line_to_message_key(m)
                                    .is_some_and(|(b, bod)| b == sender && bod == body)
                        })
                    };
                    if dup {
                        // Показывать нечего, а движок кормить надо: реплика
                        // пришла с архивной страницы, и её штамп —
                        // доказательство, что интервал над страницей не пуст.
                        // Без этого страница, целиком собранная из уже
                        // известных строк, объявлялась пустотой (прогон
                        // `p4-muc-ejabberd-arch`: «пустота … подтверждена»
                        // там, где ejabberd ответил двумя станциями).
                        self.mam_engine.note_message_arrived(&room, Some(ts_i));
                        self.mam_engine.clear_exhausted(&room);
                        tracing::debug!("MUC: копия реплики {nick} в {room} пропущена");
                        return;
                    }
                    // MAM/carbon: вставляем по метке, сохраняя хронологию.
                    {
                        let buf = &mut self.buffers.buffers[buf_idx];
                        if buf.oldest_stamp.is_none_or(|old| ts_i < old) {
                            buf.oldest_stamp = Some(ts_i);
                        }
                    }
                    let pos = {
                        let buf = &self.buffers.buffers[buf_idx];
                        buf.find_insert_pos(ts_i)
                    };
                    let buf = &mut self.buffers.buffers[buf_idx];
                    buf.insert_at(pos, line, Some(ts_i));
                    // Комнатная строка — тоже строка архивной страницы: её
                    // штамп собирает доказательство пустоты в реестр, как и
                    // в личных чатах (см. `MamEngine::note_message_arrived`).
                    self.mam_engine.note_message_arrived(&room, Some(ts_i));
                    // Сервер прислал архив — снимаем флаг исчерпания.
                    self.mam_engine.clear_exhausted(&room);
                } else {
                    // Живое сообщение: push в конец.
                    self.buffers.push_message(buf_idx, line);
                    // Снимаем exhausted: появилось новое живое сообщение,
                    // при следующей активации проверим MAM.
                    self.mam_engine.clear_exhausted(&room);
                }

                // Тост на реплику комнаты: в режиме по умолчанию только если в
                // теле прозвучал наш ник (см. `app::notify`).
                if let Some((title, text)) = self.room_notification(&room, &body) {
                    notify_osc777(&title, &text);
                }
            }
            XmppEvent::MamRowKnown { chat, stamp } => {
                // Один bookkeeping без ленты и без базы: сервер выдал на этот
                // запрос строку, которую мы уже знаем. Штамп нужен движку как
                // доказательство, что интервал над страницей не пуст
                // (`MamEngine::on_finished`), а `clear_exhausted` снимает флаг
                // «архив исчерпан» — ответ ведь пришёл.
                if let Some(ts_i) = stamp {
                    self.mam_engine.note_message_arrived(&chat, Some(ts_i));
                }
                self.mam_engine.clear_exhausted(&chat);
            }
            XmppEvent::RoomTopic { room, nick, topic } => {
                // Тема — не реплика, а событие комнаты: в лог она идёт строкой
                // `***`, как входы и выходы. Заголовок буфера не трогаем: его
                // режет tab bar, и тема в нем только мешает.
                //
                // Отдельно от ленты тема запоминается затем, чтобы её было
                // видно, когда строка `***` уползёт: комната присылает
                // `<subject/>` при входе и на смене, то есть молчание о теме
                // длилось ровно до первых десяти реплик. Ключ — тот же, что у
                // `room_occupants` (голый адрес комнаты как его дал сервер):
                // заголовок читает обе таблицы по JID буфера. Пустая тема
                // снимает запись — для наблюдателя «сбросили» и «не было»
                // неразличимы.
                if topic.trim().is_empty() {
                    self.room_topics.remove(&room);
                } else {
                    self.room_topics
                        .insert(room.clone(), topic.trim().to_string());
                }
                let ts = self.now_formatted();
                let line = format!("[{ts}] [{room}] *** {nick} changed the topic to: {topic}");
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);
                self.buffers.push_message(buf_idx, line);
            }
            XmppEvent::RoomNick { room, nick } => {
                // Ник, под которым мы стоим в комнате (пустой — вышли). Нужен
                // режиму `muc = "mentions"`: без него не отличить обращение к
                // нам от обращения к соседям.
                if nick.is_empty() {
                    // Пустой ник шлёт только `LeaveRoom` — это намеренный
                    // выход, и его эхо обязано уйти в Status, а не в воскрешённую
                    // вкладку комнаты (см. `XmppEvent::RoomPresence`).
                    self.room_nicks.remove(&room);
                    self.self_left_rooms.insert(room);
                } else {
                    self.self_left_rooms.remove(&room);
                    self.room_nicks.insert(room, nick);
                }
            }
            XmppEvent::RoomNickRefused {
                room,
                nick,
                reason,
                retry,
            } => {
                // Отказ принять ник касается конкретной комнаты — в буфере
                // статуса (прежний путь любой presence-ошибки) его никто не
                // искал. Историю при этом не запрашиваем: нас в комнату не
                // пустили, и MAM-запрос был бы вторым отказом поверх первого.
                let ts = self.now_formatted();
                let line = match retry {
                    Some(next) => format!(
                        "[{ts}] [{room}] ⚠ Nick '{nick}' refused — {reason}, retrying as '{next}'"
                    ),
                    None => format!(
                        "[{ts}] [{room}] ⚠ Nick '{nick}' refused — {reason}, no attempts left"
                    ),
                };
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.buffers.push_message(buf_idx, line);
            }
            XmppEvent::RoomOccupantRenamed {
                room,
                old_nick,
                new_nick,
            } => {
                // Переименование — событие комнаты, а не вход и не уход: в лог
                // оно идёт строкой `***`, как смена темы. Историю не просим:
                // буфер комнаты создан нашим участием, а станция 303 не
                // сообщает, что мы чего-то не видели.
                let ts = self.now_formatted();
                let line =
                    format!("[{ts}] [{room}] *** {old_nick} is now known as {new_nick}");
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.buffers.push_message(buf_idx, line);
                if let Some(occupants) = self.room_occupants.get_mut(&room) {
                    // Карточка правится на месте: позиция участника, выделение
                    // и скролл списка остаются там, где были.
                    if let Some(occupant) = occupants.iter_mut().find(|o| o.nick == old_nick) {
                        occupant.nick = new_nick;
                    }
                }
            }
            XmppEvent::RoomPresence {
                room,
                nick,
                available,
                jid,
                affiliation,
                role,
                show,
            } => {
                // Свой уход опознаётся по метке намеренного `LeaveRoom`: к этому
                // моменту `room_nicks` уже пуст, так что по нику не отличить.
                let own = !available && self.self_left_rooms.remove(&room);
                // Комната, из которой вышли сами и ещё ждёшь эхо, — её вкладку
                // человек закрыл сознательно.
                let left_on_purpose = self.self_left_rooms.contains(&room);
                if own || left_on_purpose {
                    let ts = self.now_formatted();
                    let status = if available { "joined" } else { "left" };
                    let line = format!("[{ts}] [{room}] {nick} {status}");
                    // Ни строки в комнату, ни новой вкладки: эхо нашего же
                    // `unavailable` иначе воскрешало бы закрытую минуту назад
                    // вкладку и тянуло для неё историю из MAM.
                    self.buffers.push_message(status_idx, line);
                    if own {
                        // Состав аннулируем целиком: с нового входа сервер
                        // пришлёт его заново, а держать карточки комнаты, где
                        // нас уже нет, не за чем.
                        self.room_occupants.remove(&room);
                    }
                    return;
                }

                // Stale unavailable от предыдущей сессии при reconnect:
                // сервер шлёт unavailable для старого ресурса, но мы
                // не выходили — это stale, игнорируем целиком.
                // TODO: учитывать codes 301/307/321/322 (kick/ban/remove)
                if !available && self.room_nicks.get(&room).map_or(false, |n| n == &nick) {
                    return;
                }

                let ts = self.now_formatted();
                let status = if available { "joined" } else { "left" };
                let line = format!("[{ts}] [{room}] {nick} {status}");
                let buf_idx = self.buffers.get_or_create_muc(&room);
                self.load_history_if_empty(buf_idx);
                self.buffers.push_message(buf_idx, line);

                // Трекинг occupant count и списка участников
                let occupants = self.room_occupants.entry(room.clone()).or_default();
                if available {
                    match occupants.iter_mut().find(|o| o.nick == nick) {
                        // Повторное presence'е того же ника (смена show,
                        // выдача голоса): обновляем карточку, а не заводим дубль.
                        Some(o) => {
                            if jid.is_some() {
                                o.jid = jid;
                            }
                            if affiliation.is_some() {
                                o.affiliation = affiliation;
                            }
                            if role.is_some() {
                                o.role = role;
                            }
                            // В отличие от полей `<item/>`, отсутствие `<show/>`
                            // значимо: это «снова доступен», а не «сервер ничего
                            // не прислал». Присваиваем всегда — иначе «не
                            // беспокоить» висело бы до конца сессии.
                            o.show = show;
                        }
                        None => occupants.push(Occupant {
                            nick: nick.clone(),
                            jid,
                            affiliation,
                            role,
                            show,
                        }),
                    }
                } else {
                    occupants.retain(|o| o.nick != nick);
                    // После удаления участников корректируем выделение и скролл
                    if self.occupants_selected >= occupants.len() {
                        self.occupants_selected = occupants.len().saturating_sub(1);
                    }
                    let max_off = occupants.len().saturating_sub(
                        self.occupants_visible_height.get().max(1),
                    );
                    if self.occupants_offset > max_off {
                        self.occupants_offset = max_off;
                    }
                }
                // Обновляем заголовок буфера с occupant count.
                let current = occupants.len();
                let title = self.buffers.buffers[buf_idx]
                    .title
                    .split(" [")
                    .next()
                    .unwrap_or(&self.buffers.buffers[buf_idx].title)
                    .to_string();
                self.buffers.buffers[buf_idx].title = format!("{} [{}]", title, current);
            }
            XmppEvent::ChatState { from, state } => {
                // В 1-на-1 ресурс — чужое устройство, а разговор один, поэтому
                // отметка принадлежит голому JID: `composing` приезжает с
                // `alice@example.org/телефон`, а человек смотрит в буфер
                // `alice@example.org`. В комнате ресурс — ник участника, и тот
                // же срез превращает весь состав в одно лицо: `paused` одного
                // гасит чужую печать, `composing` одного зажигает знак на весь
                // разговор. Ключ выбирается по типу беседы — тем же предикатом,
                // что и `type` у уходящей станции.
                let bare = from.to_bare();
                let room = conversation_is_a_room(self, &bare);
                // XEP-0085 §5.5 п.3: `<gone/>` от другого участника
                // игнорируется. Он значит «покинул комнату», а не «закрыл чат
                // со мной», и таких станций в комнате ровно столько, сколько в
                // ней уходят. Чужая отметка доживёт до `TYPING_TIMEOUT`, больше
                // она ничем не обязана.
                if room && state == "gone" {
                    tracing::debug!("chat state {state} from {from} ignored in a room");
                    return;
                }
                let sender = if room {
                    from.to_string()
                } else {
                    bare.to_string()
                };
                // Зажигает только `composing`, всё остальное гасит. Раньше
                // `paused` дописывал в Status вторую строку, а `active`,
                // `inactive` и `gone` уходили в debug-лог: собеседник закрыл
                // чат и ушёл, а «печатает…» осталось висеть в скроллбэке
                // навсегда — и в том буфере, где его никто не ждёт.
                self.set_typing(&sender, state == "composing", Instant::now());
                tracing::debug!("chat state {state} from {from}");
            }
            XmppEvent::MessageReceipt { id, from } => {
                // XEP-0184: отмечаем сообщение прямо в чат-буфере. Ищем строку
                // по содержимому, а не по сохранённому индексу: пока ждали
                // квитанцию, буфер мог сжаться (`max_lines`), пересобраться
                // (`/clear`) или сдвинуться вниз MAM-backfill'ом — индекс
                // указывал бы на соседнее сообщение либо чужой буфер.
                let marked = self
                    .pending_receipts
                    .remove(&id)
                    .and_then(|(key, line)| self.buffers.find_by_jid(&key).map(|idx| (idx, line)))
                    .is_some_and(|(buf_idx, line)| {
                        let buf = &mut self.buffers.buffers[buf_idx];
                        match buf.messages.iter().position(|m| *m == line) {
                            Some(pos) => {
                                if !buf.messages[pos].starts_with('✓') {
                                    buf.messages[pos].insert_str(0, "✓ ");
                                }
                                true
                            }
                            None => false,
                        }
                    });
                if !marked {
                    let nick = from.node().map(|n| n.as_ref()).unwrap_or("?");
                    self.buffers
                        .push_message(status_idx, format!("✓ {nick} received [{id}]"));
                }
            }
            XmppEvent::ChatMarker { from, marker, marker_id } => {
                // XEP-0333: контакт отметил сообщение. Показываем в status.
                let nick = from.node().map(|n| n.as_ref()).unwrap_or("?");
                let what = match marker.as_str() {
                    "received" => "получено",
                    "displayed" => "прочитано",
                    "acknowledged" => "отвечено",
                    m => m,
                };
                match &marker_id {
                    Some(id) => self.buffers.push_message(
                        status_idx,
                        format!("◉ {nick} {what} [{id}]"),
                    ),
                    None => self.buffers.push_message(
                        status_idx,
                        format!("◉ {nick} {what}"),
                    ),
                }
            }
            XmppEvent::MoodReceived { from, mood, text } => {
                // Настроение принадлежит контакту, а не сессии: `mood`
                // приходит с ресурсом (`alice@example.org/телефон`), а ростер
                // ключуется по голому JID. Под полным JID отметка была бы
                // недостижима для ростера и заводилась бы на каждый девайс.
                let bare = from.to_bare().to_string();
                // Ключ — нормализованный голый JID: ростер и заголовок чата
                // ищут настроение по строке ростера (`RosterEntry::jid` =
                // `roster_key`), а `Alice@example.org` оставил бы отметку,
                // которую никто не умеет спросить.
                let key = roster_key(&bare);
                // Подпись `<text/>` хранится вместе с именем: заголовок чата и
                // `/whois` спрашивают настроение у таблицы, а локальная
                // переменная обработчика туда не доезжала.
                let stored = ContactMood {
                    name: mood,
                    note: text
                        .as_deref()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(str::to_owned),
                };
                let display_mood = stored.display();
                // Показываем в статус-буфере
                let nick = from.node().map(|n| n.as_ref()).unwrap_or(&bare);
                // Прежняя проверка сравнивала имена, и смена одной подписи
                // («happy (кофе)» → «happy (отдыхаю)») проходила молча.
                let previous = self.contact_moods.insert(key, stored.clone());
                if previous != Some(stored) {
                    self.buffers
                        .push_message(status_idx, format!("🎭 {nick} mood: {display_mood}"));
                }
            }
            XmppEvent::OxSignature {
                from,
                valid,
                fingerprint,
            } => {
                let from_str = from.to_string();
                let bare = crate::xmpp::bare_key(&from_str);
                // Сохраняем результат подписи для маркировки следующего сообщения
                self.ox_sig_status.insert(bare.clone(), valid);
                let nick: &str = from.node().map(|n| n.as_ref()).unwrap_or(&from_str);
                if valid {
                    if let Some(fpr) = fingerprint {
                        self.buffers.push_message(
                            status_idx,
                            format!("🔑 {nick} signed (OX v4: {fpr:.16}…)"),
                        );
                    } else {
                        self.buffers
                            .push_message(status_idx, format!("🔑 {nick} signed (OX)"));
                    }
                } else {
                    self.buffers
                        .push_message(status_idx, format!("⚠ {nick} OX signature INVALID"));
                }
            }
            XmppEvent::OxUndecryptable { from, reason } => {
                // Заглушка из `<body/>` остаётся в ленте, но человек обязан
                // понять её смысл: «доставлено и не читается» — это не
                // потерянное сообщение и не молчание собеседника.
                let from_str = from.to_string();
                let bare = crate::xmpp::bare_key(&from_str);
                if !self.ox_undecryptable_warned.insert(bare.clone()) {
                    tracing::debug!("OX: {bare} не читается снова — не повторяемся");
                    return;
                }
                let nick: &str = from.node().map(|n| n.as_ref()).unwrap_or(&from_str);
                self.buffers.push_message(
                    status_idx,
                    format!("🔒 {nick} OpenPGP: сообщение не расшифровано — {reason}"),
                );
                self.buffers.push_message(
                    status_idx,
                    format!("   → /ox key {bare} — проверить, есть ли ключ собеседника"),
                );
            }
            XmppEvent::OxEncryptRefused { jid, reason } => {
                // Сообщение не ушло, а строка ввода уже пуста: без этой строки
                // чат молчал бы так, будто реплика доставлена.
                let jid_str = jid.to_string();
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                self.buffers.push_message(
                    status_idx,
                    format!("🔒 {nick}: сообщение НЕ отправлено (OpenPGP) — {reason}"),
                );
            }
            XmppEvent::OxEncryptUnencrypted { jid } => {
                let jid_str = jid.to_string();
                let bare = crate::xmpp::bare_key(&jid_str);
                if !self.ox_encrypt_warned.insert(bare.clone()) {
                    tracing::debug!("OX: {bare} снова без ключа — не повторяемся");
                    return;
                }
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                self.buffers.push_message(
                    status_idx,
                    format!(
                        "🔓 {nick}: ключ не найден — сообщение ушло открытым текстом \
                         (encrypt = \"auto\")"
                    ),
                );
            }
            XmppEvent::OxKeyChanged { jid, old, new } => {
                // Подмена ключа — не «ключ обновился»: это тот самый случай,
                // ради которого TOFU и существует, и молчать о нём нельзя.
                let jid_str = jid.to_string();
                let bare = crate::xmpp::bare_key(&jid_str);
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                self.buffers.push_message(
                    status_idx,
                    format!("⚠ {nick}: отпечаток OpenPGP сменился {old:.16}… → {new:.16}…"),
                );
                self.buffers.push_message(
                    status_idx,
                    format!("   → шифрование остановлено; подтвердить: /ox trust {bare}"),
                );
            }
            XmppEvent::SmStatus { active, resumed } => {
                self.sm_active = active;
                if resumed {
                    self.sm_resumed = true;
                    self.buffers
                        .push_message(status_idx, "↻ Stream resumed (SM)".into());
                }
                if !active {
                    self.sm_resumed = false;
                }
                tracing::debug!("SM status: active={active}, resumed={resumed}");
            }
            XmppEvent::OxStatus {
                active,
                fingerprint,
            } => {
                self.ox_active = active;
                if let Some(fpr) = fingerprint {
                    self.ox_fingerprint = Some(fpr);
                } else if !active {
                    self.ox_fingerprint = None;
                }
                tracing::debug!(
                    "OX status: active={active}, fingerprint={:?}",
                    self.ox_fingerprint
                );
            }
            XmppEvent::OxKeyCached { jid, fingerprint } => {
                // Обновляем или добавляем запись; удаляем старую, если jid совпадает
                self.ox_cached_keys.retain(|(j, _)| j != &jid);
                self.ox_cached_keys.push((jid, fingerprint));
                tracing::debug!("OX key cached, total keys: {}", self.ox_cached_keys.len());
            }            XmppEvent::OxKeysFetched { jid, fetched, detail } => {
                // Итог PEP-запроса (`/ox fetch`, автозапрос). Успех коротко:
                // сами ключи уже объявили себя строками OxKeyCached. Отказ —
                // развернуто и с подсказкой: «сервер не ответил на disco» и
                // «ключей не публикуют» без этой строки неразличимы.
                let jid_str = jid.to_string();
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                let bare = crate::xmpp::bare_key(&jid_str);
                // Вердикт — туда, где его и ждали: `/ox fetch` отозвался
                // «запрошил…» в буфере контакта, значит и ответ идёт в него же
                // (прогон П.31: строка легла в скрытую вкладку Status, и ни
                // драйвер, ни пользователь итога не увидели). Чата контакта
                // нет (автозапрос при шифровании) — строка остаётся в Status,
                // как у прочих фоновых OX-событий.
                let target = self.buffers.find_by_jid(&bare).unwrap_or(status_idx);
                if fetched > 0 {
                    self.buffers
                        .push_message(target, format!("🔑 {nick}: ключей OpenPGP получено — {fetched}"));
                } else {
                    self.buffers
                        .push_message(target, format!("🔑 {nick}: ключ OpenPGP не получен — {detail}"));
                    self.buffers.push_message(
                        target,
                        format!("   → можно импортировать вручную: /ox import <файл> {bare}"),
                    );
                }
            }
            XmppEvent::OxKeyImported { jid, fingerprint, detail } => {
                let jid_str = jid.to_string();
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                if detail.is_empty() {
                    self.buffers.push_message(
                        status_idx,
                        format!("🔑 {nick}: ключ импортирован — {fingerprint}"),
                    );
                    // Снимок просим всегда: импорт мог добавить контакта,
                    // которого в зеркале ещё нет.
                    self.refresh_ox_store();
                } else {
                    self.buffers
                        .push_message(status_idx, format!("🔑 {nick}: импорт не удался — {detail}"));
                }
            }
            XmppEvent::OxKeyTrusted { jid, confirmed } => {
                let jid_str = jid.to_string();
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                match confirmed {
                    Some(fpr) => {
                        self.buffers.push_message(
                            status_idx,
                            format!("✔ {nick}: ключ {fpr} подтверждён, шифрование возобновлено"),
                        );
                        self.refresh_ox_store();
                    }
                    None => self.buffers.push_message(
                        status_idx,
                        format!("ℹ {nick}: подтверждать нечего — кандидата нет"),
                    ),
                }
            }
            XmppEvent::OxKeyForgotten { jid, removed } => {
                let jid_str = jid.to_string();
                let bare = crate::xmpp::bare_key(&jid_str);
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                self.buffers.push_message(
                    status_idx,
                    format!(
                        "🗑 {nick}: ключ забыт{}",
                        if removed == 0 { " (жила только в памяти)" } else { "" }
                    ),
                );
                // Локальную копию срезаем сразу: ждать ответного снимка —
                // значит показать человеку уже удалённый контакт в `/ox keys`.
                self.ox_cached_keys.retain(|(j, _)| crate::xmpp::bare_key(j) != bare);
                self.refresh_ox_store();
            }
            XmppEvent::OxEncryptSet { contact, mode } => {
                match contact {
                    None => {
                        self.ox_encrypt_mode = mode.clone();
                        // Аккаунтный режим сносит персональные и на проводе —
                        // зеркало обязано врать ровно столько же, сколько есть.
                        self.ox_contact_modes.clear();
                        self.buffers
                            .push_message(status_idx, format!("🔐 режим шифрования: {mode}"));
                    }
                    Some(c) => {
                        let bare = crate::xmpp::bare_key(&c.to_string());
                        match mode.as_str() {
                            "reset" => {
                                self.ox_contact_modes.remove(&bare);
                                self.buffers.push_message(
                                    status_idx,
                                    format!("🔐 {bare}: персональный режим снят, правит аккаунтный"),
                                );
                            }
                            "nothing" => self.buffers.push_message(
                                status_idx,
                                format!("ℹ {bare}: персонального режима не было — снимать нечего"),
                            ),
                            m => {
                                self.ox_contact_modes.insert(bare.clone(), m.to_string());
                                self.buffers.push_message(
                                    status_idx,
                                    format!("🔐 {bare}: режим шифрования — {m}"),
                                );
                            }
                        }
                    }
                }
            }
            XmppEvent::OxKeyStoreStatus { available, contacts } => {
                self.ox_keystore_available = available;
                self.ox_contacts = contacts.clone();
                tracing::debug!("OX: снимок хранилища — {} контактов", contacts.len());
            }
            XmppEvent::OxKeyRepublished { jid, ok, detail } => {
                let jid_str = jid.to_string();
                let nick: &str = jid.node().map(|n| n.as_ref()).unwrap_or(&jid_str);
                if ok {
                    self.buffers
                        .push_message(status_idx, format!("✔ {nick}: ключ опубликован в PEP"));
                } else {
                    self.buffers
                        .push_message(status_idx, format!("⚠ {nick}: публикация не удалась — {detail}"));
                }
            }
            XmppEvent::OxKeyPublished { fpr, ok, detail } => {
                // Полный сороказначный отпечаток съедает строку, не добавляя
                // ни буквы: человеку достаточно префикса, он уникален.
                let short = fpr.get(..16).unwrap_or(fpr.as_str());
                if ok {
                    self.buffers
                        .push_message(status_idx, format!("✔ PEP: ключ {short} опубликован"));
                } else {
                    self.buffers.push_message(
                        status_idx,
                        format!("⚠ PEP: публикация ключа {short} не удалась — {detail}"),
                    );
                }
            }
            XmppEvent::Roster { items } => {
                // Ростер-ответ сервера получен — пусть даже с нулём
                // контактов: с этого момента пустой список означает
                // «контактов нет», а не «мы ещё не дождались», и правило
                // парковки незнакомцев (`crate::strangers`) получает на что
                // опираться.
                self.roster_ready = true;
                // IQ-ростер пришёл с сервера: обновляем группы контактов.
                // Presence-построенные записи уже есть; добавляем к ним группы.
                for ri in items {
                    let nkey = roster_key(&ri.jid);
                    tracing::debug!(
                        "roster IQ: key='{nkey}' ri.jid='{}' name={:?} groups={:?}",
                        ri.jid,
                        ri.name,
                        ri.groups
                    );
                    if let Some(existing) = self.roster.get_mut(&nkey) {
                        tracing::debug!("roster IQ FOUND key='{nkey}': old groups={:?} roster_name={:?} presence={:?} display='{}'",
                            existing.groups, existing.roster_name, existing.presence, existing.display);
                        existing.groups = ri.groups;
                        existing.roster_name = ri.name.clone();
                        if let Some(n) = ri.name {
                            existing.display = format!("{}{n}", presence_icon(existing.presence));
                        } else {
                            let nick = ri.jid.split('@').next().unwrap_or(&ri.jid).to_string();
                            existing.display =
                                format!("{}{nick}", presence_icon(existing.presence));
                        }
                        tracing::debug!("roster IQ AFTER update: groups={:?} roster_name={:?} presence={:?} display='{}'",
                            existing.groups, existing.roster_name, existing.presence, existing.display);
                    } else {
                        let nick = ri.name.clone().unwrap_or_else(|| {
                            ri.jid.split('@').next().unwrap_or(&ri.jid).to_string()
                        });
                        tracing::debug!("roster IQ NEW key='{nkey}': inserting with nick='{nick}'");
                        self.roster.insert(
                            nkey,
                            RosterEntry {
                                jid: roster_key(&ri.jid),
                                display: format!("– {nick}"),
                                presence: RosterPresence::Offline,
                                groups: ri.groups,
                                roster_name: ri.name,
                            },
                        );
                    }
                }
            }
            XmppEvent::RosterRemove { jid } => {
                // Удаляем контакт из UI-ростера.
                let key = roster_key(&jid);
                self.roster.remove(&key);
                // Закрываем буфер, если открыт (страховка — /roster remove уже
                // закрыл его, но мог не найти по JID). Через воронку
                // `close_buffer`: если это был открытый разговор, экран уезжает
                // к соседу, и состояние поиска за собой он унести не должен.
                if let Some(idx) = self.buffers.find_by_jid(&jid) {
                    self.close_buffer(idx);
                }
                // Очищаем SQLite-историю.
                if let Some(h) = &self.history {
                    let deleted = crate::history::lock_history(h).is_some_and(|history| {
                        jid.parse::<Jid>().ok().is_some_and(|j| {
                            history
                                .delete_thread(&j.to_bare().to_string())
                                .is_ok()
                        })
                    });
                    // Кеш `/search` отдаёт и пустой ответ, поэтому удалённый
                    // разговор иначе продолжал бы всплывать в выдаче до
                    // перезапуска клиента.
                    if deleted {
                        crate::xmpp::invalidate_search_cache();
                    }
                }
                tracing::info!("RosterRemove: {jid} — removed from roster, buffer, and history");
            }
            XmppEvent::RosterItemRemoved { jid } => {
                // Ростер-пуш с `subscription='remove'` (RFC 6121 §2.5.2, успех
                // удаления сервер раздаёт push-ом по §2.1.6): запись удалили на
                // сервере, чаще всего с другого клиента.
                // Зачищаем ровно ростер: буфер чата и SQLite-историю рвёт
                // локальный `/remove`, а удаление записи на сервере историю
                // переписки не отменяет и закрытый по чужой инициативе чат
                // был бы потерей данных.
                let key = roster_key(&jid);
                if self.roster.remove(&key).is_some() {
                    let ts = self.now_formatted();
                    self.buffers.push_message(
                        status_idx,
                        format!("[{ts}] ≡ {jid} removed from the roster by the server"),
                    );
                }
                tracing::info!("RosterItemRemoved: {jid}");
            }
            XmppEvent::FileTransfer(event) => {
                self.handle_ft_event(event);
            }
            XmppEvent::SearchResult {
                query,
                items,
                lines,
            } => self.render_search_results(status_idx, query, items, lines),
            XmppEvent::MamWalkStepped { target, report } => {
                // XMPP-задача шлёт это перед `MamFinished` того же `<fin/>`:
                // движок принимает шаг провода и его автомат, чтобы не считать
                // тот же ход вторым автоматом (Ш25).
                self.mam_engine.adopt_wire(&target, *report);
            }
            XmppEvent::MamFinished {
                complete,
                target,
                rsm_after,
                rsm_first,
                stable,
            } => {
                if let Some(ref target) = target {
                    // XEP-0313 §4.2: сервер сам сказал, что результаты могут
                    // ещё измениться. Отмечаем ДО `on_finished` — он снимает
                    // сессию, и предупреждение стало бы некому учесть.
                    if !stable {
                        self.mam_engine.mark_unstable(target);
                    }
                    let key = target.to_bare().to_string();
                    let buf_msg_count = self
                        .buffers
                        .find_by_jid(&key)
                        .map(|idx| self.buffers.buffers[idx].messages.len())
                        .unwrap_or(0);

                    // Начальную выгрузку комнат (MAM при `Event::Online`)
                    // движок не ведёт: сессии нет, `on_finished` отдаёт пустой
                    // результат — и слово сервера «страниц больше»
                    // выбрасывалось молча, а обрезок окна был неотличим от
                    // «архива столько и есть». Проверка обязательна до
                    // `on_finished`: он снимает сессию, и живая сессия после
                    // него выглядела бы отсутствующей, а у движка свой
                    // прогресс — вторая строка сверху удвоила бы его.
                    if !complete && !self.mam_engine.has_session(&key) {
                        let ts = self.now_formatted();
                        self.buffers.push_message(
                            status_idx,
                            format!("[{ts}] ⚠ архив {key} оборван на первой странице — докачка: /mam history --all"),
                        );
                    }

                    let result = self.mam_engine.on_finished(
                        target,
                        complete,
                        rsm_after,
                        rsm_first,
                        buf_msg_count,
                    );
                    self.apply_mam_result(result);
                }
            }
            XmppEvent::MamError { target, reason } => {
                // Сервер отверг запрос: сессия снимается, архив не «загружен»
                // и не исчерпан (см. MamEngine::fail_session).
                if let Some(ref target) = target {
                    let result = self.mam_engine.fail_session(target, &reason);
                    self.apply_mam_result(result);
                }
            }
            XmppEvent::MamPrefs { prefs } => {
                // Политика живёт дольше сессий, которым она что-то объясняет:
                // сервер отдаёт её один раз на коннект (App::mam_prefs).
                tracing::debug!(
                    "MAM prefs: default={:?}, always={}, never={}",
                    prefs.default,
                    prefs.always.len(),
                    prefs.never.len()
                );
                self.mam_prefs = Some(prefs);
            }
            XmppEvent::BookmarksUpdated { items } => {
                tracing::debug!("Bookmarks updated: {} items", items.len());
                self.bookmarks = items;
                // Если буфер букмарков открыт — обновляем его содержимое.
                if let Some(b_idx) = self
                    .buffers
                    .buffers
                    .iter()
                    .position(|b| b.kind == crate::buffer::BufferKind::Bookmarks)
                {
                    let save_active = self.buffers.active;
                    self.buffers.activate(b_idx);
                    self.populate_bookmarks_buffer();
                    self.buffers.activate(save_active);
                }
            }
        }
    }

    /// Разложить события MAM-движка по буферам и отправить продолжение
    /// (RSM-страницу, следующий сегмент и т.д.). Общий финал для `MamFinished`
    /// и `MamError`: у них разное решение движка, а разбор событий один.
    fn apply_mam_result(&mut self, mut result: crate::mam::MamResult) {
        // Показываем статус пользователю (в буфер контакта, не активный)
        for event in &result.events {
            match event {
                MamEvent::Progress { jid, message }
                | MamEvent::Complete { jid, message } => {
                    tracing::info!("MAM: {jid} — {message}");
                    let finished = matches!(event, MamEvent::Complete { .. });
                    if let Some(buf_idx) = self.buffers.find_by_jid(jid) {
                        self.buffers.buffers[buf_idx].push(message.clone());
                        // Галочка «архив загружен» над пустой лентой — самая
                        // обидная из правдивых строк: она верна и бесполезна.
                        if finished {
                            self.explain_unarchived(jid, buf_idx);
                        }
                    }
                }
                MamEvent::GapConfirmed { jid, from, to } => {
                    // Единственный источник метки — ответ сервера: сюда движок
                    // приводит пустой ДОКАЗАТЕЛЬНО сегмент. Ни ошибка
                    // транспорта, ни таймаут метку не ставят (см. `fail_session`).
                    tracing::info!("MAM: {jid} — пустота {from}→{to} подтверждена");
                    if let Some(history) = self.history.clone() {
                        if let Some(h) = crate::history::lock_history(&history) {
                            if let Err(e) = h.record_mam_gap(jid, *from, *to) {
                                tracing::warn!("MAM: метка пустоты не записана: {e}");
                            }
                        }
                    }
                    if let Some(buf_idx) = self.buffers.find_by_jid(jid) {
                        self.render_gap_markers(buf_idx, jid);
                    }
                }
                MamEvent::SessionDone { jid } => {
                    tracing::debug!("MAM session done: {jid}");
                    // Проводной обход (П.20) пережил свою сессию: движок
                    // решил кончиться раньше, чем план исчерпал себя (курсор
                    // заел, сервер оборвал выдачу). Оставим автомат на проводе
                    // — он попросит страницу, которую уже никто не ждёт.
                    if self.mam_unwire(jid) {
                        self.send_commands(vec![XmppCommand::CancelMamWalk {
                            jid: jid.clone(),
                        }]);
                    }
                }
                _ => {}
            }
        }

        self.send_mam_commands(&mut result);
    }

    /// XEP-0441: пустая лента при политике «не архивировать» — не потеря, а
    /// ровно то, что сервер обещал. Молчать здесь значит оставить человека
    /// искать баг там, где его нет.
    fn explain_unarchived(&mut self, jid: &str, buf_idx: usize) {
        // Личные предпочтения решают за личный архив. Комнатный архив живёт на
        // самой комнате и политикой пользователя не описывается вовсе.
        if self.buffers.buffers[buf_idx].kind == crate::buffer::BufferKind::Muc {
            return;
        }
        // Реплика из архива или из локальной истории несёт метку времени;
        // строки самой выгрузки («✓ Архив загружен.», «→ Сегмент…») пишутся без
        // неё. Значит хоть одна помеченная строка — разговор не пустой.
        if self.buffers.buffers[buf_idx]
            .stamps
            .iter()
            .any(|stamp| stamp.is_some())
        {
            return;
        }
        let decision = match &self.mam_prefs {
            // Политика неизвестна (сервер молчит или не поддерживает XEP-0441):
            // «не архивируется» было бы утверждением без основания.
            None => return,
            Some(prefs) => prefs.decision(jid, |contact| self.roster.contains_key(contact)),
        };
        let reason = match decision {
            ArchiveDecision::ListedNever => "адресат в списке «не архивировать»",
            ArchiveDecision::DefaultNever => "политика default='never'",
            ArchiveDecision::NotInRoster => "собеседника нет в ростере, а политика default='roster'",
            ArchiveDecision::Archived => return,
        };
        let ts = self.now_formatted();
        self.buffers.buffers[buf_idx].push(format!(
            "[{ts}] ℹ Этот разговор сервер не архивируется: {reason} (XEP-0441) — в архиве искать нечего."
        ));
    }

    /// Вызывается при каждом нажатии клавиши в поле ввода — и только после
    /// реального изменения поля: `replace_input`, подставляющий строку из
    /// истории, сюда не заходит, поэтому правку от подстановки тут и различают.
    pub fn on_typed(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        self.end_history_walk_if_edited();
        self.last_typed = Instant::now();
        if !self.composing_sent {
            self.composing_sent = true;
            // Тот же адрес, что у `send_chat`, `check_composing_timer` и ветки
            // FocusLost — `current_target`, а не `active_jid()`. Иначе после
            // `/msg` или клика по JID «composing» уходит в старый буфер, а
            // «paused» по настоящему адресу, и у первого собеседника индикатор
            // «печатает…» остаётся навсегда.
            if let Some(target) = self.current_target.clone() {
                if let Ok(to) = target.parse::<Jid>() {
                    let groupchat = conversation_is_a_room(self, &to);
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "composing".into(),
                        groupchat,
                    });
                }
            }
        }
    }

    /// Проверяет, не пора ли отправить paused.
    pub(crate) fn check_composing_timer(&mut self, cmd_tx: &mpsc::UnboundedSender<XmppCommand>) {
        if self.composing_sent && self.last_typed.elapsed() > Duration::from_secs(2) {
            self.composing_sent = false;
            if let Some(target) = &self.current_target {
                if let Ok(to) = target.parse::<Jid>() {
                    let groupchat = conversation_is_a_room(self, &to);
                    let _ = cmd_tx.send(XmppCommand::SendChatState {
                        to,
                        state: "paused".into(),
                        groupchat,
                    });
                }
            }
        }
    }

    /// Запомнить или снять отметку «печатает» для адресата: голого JID
    /// контакта в 1-на-1 и полного — у участника комнаты.
    ///
    /// `now` передаётся извне, а не берётся внутри: иначе срок годности
    /// отметки нельзя было бы проверить нигде, кроме как проспав минуту.
    /// Заодно чистит протухшие отметки — иначе список рос бы на каждый
    /// приходящий `composing` до конца сессии.
    fn set_typing(&mut self, jid: &str, typing: bool, now: Instant) {
        self.typing.retain(|(other, _)| other != jid);
        if typing {
            self.typing.push((jid.to_string(), now));
        }
        self.typing
            .retain(|(_, at)| now.saturating_duration_since(*at) < TYPING_TIMEOUT);
    }

    /// Печатает ли владелец этого разговора. Ключ отметки — адресат приехавшей
    /// станции, а спрашивается она адресом открытого буфера; в комнате это разные
    /// адреса (`room@conf/nick` против `room@conf`), поэтому сравниваются голые
    /// JID. Знак «кто-то в комнате печатает» держится, пока печать свежа у
    /// любого участника, и гаснет вместе с последней свежей отметкой, а не с
    /// первым чужим `paused`.
    pub fn is_typing(&self, jid: &str, now: Instant) -> bool {
        self.typing.iter().any(|(key, at)| {
            same_conversation(key, jid) && now.saturating_duration_since(*at) < TYPING_TIMEOUT
        })
    }

    /// Момент, когда картинка кадра устареет сама: отметки «печатает»
    /// гаснут в `at + TYPING_TIMEOUT`, а после последнего дедлайна
    /// экран статичен до следующего события. `None` — тикать нечему,
    /// периодический рендер не нужен.
    pub(crate) fn next_visual_deadline(&self) -> Option<Instant> {
        self.typing
            .iter()
            .map(|(_, at)| *at + TYPING_TIMEOUT)
            .min()
    }

    /// Истёк ли после последнего нарисованного кадра какой-нибудь
    /// видимый таймер — надо перерисовать, хотя событий не было.
    pub(crate) fn visual_tick_due(&self, last_render: Instant, now: Instant) -> bool {
        self.next_visual_deadline()
            .is_some_and(|due| due <= now && last_render < due)
    }

    /// Сколько цикл спит в `poll` клавиатуры до следующего прохода.
    ///
    /// `xmpp_pending` — лежит ли что-нибудь в канале XMPP-событий на момент
    /// сна. Спать тогда нельзя: такт — 200 мс в фокусе и до 5 с без него, а
    /// будит `poll` только клавиатура, так что архивная лавина протекала бы в
    /// ленту минутами (сколько мы принимаем за проход — [`MAX_EVENTS_PER_TICK`],
    /// здесь решается только сон между проходами). Нулевой сон ввод не
    /// голодает: `poll(0)` возвращается немедленно, и клавиатура остаётся
    /// опрашиваемой на каждом проходе.
    pub(crate) fn tick_sleep_ms(&self, xmpp_pending: bool) -> u64 {
        if xmpp_pending {
            return 0;
        }
        // 50 мс снизу — чтобы пульс composing (50 мс tick_rate по XEP-0085) не
        // терял такты. Кадр по этому числу больше не ходит: он по `dirty`.
        if self.focused {
            self.ui.render_idle_ms.max(50)
        } else {
            (self.ui.render_idle_ms * 10).min(5000).max(1000)
        }
    }

    /// Обновить подсветку ошибок в строке ввода.
    pub fn update_spell_highlights(&mut self) {
        let checker = match &self.spell_checker {
            Some(c) if c.is_available() => c,
            _ => return,
        };

        // Собираем подсветки, чтобы избежать borrow conflict с self.input
        let mut highlights: Vec<((usize, usize), (usize, usize))> = Vec::new();
        let error_style = self.theme.error_style();

        // Пересчёт — только когда изменился ввод или тема: цикл рисования
        // зовёт эту функцию на каждом витке, а без проверки на длинной строке
        // словарь перебирался бы по несколько раз за нажатие клавиши.
        let key = (self.input.lines().to_vec(), error_style);
        if self.spell_highlights_for.as_ref() == Some(&key) {
            return;
        }

        for (row, line) in self.input.lines().iter().enumerate() {
            let results = checker.check_line(line);
            for (_word, start, end, result) in &results {
                if matches!(result, crate::spell::SpellCheckResult::Misspelled) {
                    highlights.push(((row, *start), (row, *end)));
                }
            }
        }

        // Очищаем старые и применяем новые подсветки
        self.input.clear_custom_highlight();
        for (range_start, range_end) in highlights {
            self.input
                .custom_highlight((range_start, range_end), error_style, 1);
        }
        self.spell_highlights_for = Some(key);
    }
}

#[cfg(test)]
mod tests_такт {
    use crate::config::UiConfig;
    use crate::test_harness::make_app;
    use std::time::Duration;

    /// Цикл обязан не спать, пока XMPP-события лежат в канале: такт будится
    /// только клавиатурой, и до Ш24 архивная комната (2008 строк) протекала в
    /// ленту полторы минуты при полностью разобранном проводе.
    #[test]
    fn test_такт_не_спит_пока_канал_неполит() {
        let mut app = make_app();
        app.focused = true;
        assert_eq!(app.tick_sleep_ms(true), 0, "событие ждёт — спать нечего");
        assert_eq!(app.tick_sleep_ms(false), 200, "пустой канал — штатный такт");

        app.focused = false;
        assert_eq!(app.tick_sleep_ms(true), 0, "без фокуса лавина не повод спать");
        assert_eq!(app.tick_sleep_ms(false), 2000, "без фокуса такт вдесятеро длиннее");

        // Низ такта и потолок — из конфига: пульс composing (50 мс по XEP-0085)
        // не должен теряться, а сон без фокуса — разрастаться до бесконечности.
        app.ui.render_idle_ms = 10;
        app.focused = true;
        assert_eq!(app.tick_sleep_ms(false), 50, "нижняя граница такта — 50 мс");
        app.focused = false;
        assert_eq!(app.tick_sleep_ms(false), 1000, "без фокуса короче секунды не бывает");
    }

    /// Причина числа в `MAX_EVENTS_PER_TICK`, а не вкус: полный проход
    /// приёмника обязан оставаться дешевле такта сна, иначе задержка клавиши
    /// станет хуже того пустого ожидания, от которого цикл и так не отдыхает.
    /// Меры 26-12-2026 (`cpu_sim_tests::cpu_sim_лавина_архивных_строк`,
    /// debug-сборка): станция — 0,065 мс CPU, кадр — 38 мс; запас троекратный.
    #[test]
    fn test_бюджет_прохода_дешевле_такта_сна() {
        let станция = Duration::from_micros(200);
        let кадр = Duration::from_millis(60);
        let такт = Duration::from_millis(UiConfig::default().render_idle_ms);
        let проход = станция * crate::app::MAX_EVENTS_PER_TICK as u32 + кадр;
        assert!(
            проход < такт,
            "полный приём {} событий стоит {проход:?}, а такт сна — {такт:?}: \
             задержка клавиши вылезет за пустое ожидание",
            crate::app::MAX_EVENTS_PER_TICK
        );
    }
}
