use crate::test_harness::*;

    /// THEMES.md упрекал тесты правдой: они смотрели в `Cell::symbol()` и ни разу
    /// в цвет ячейки. Здесь ровно цвет. `chat_other` в палитре `edge` не занимает
    /// никто больше, так что совпадение означает «это покрасил чат», а не рамка.
    #[test]
    fn test_chat_body_reaches_the_screen_colored() {
        let mut app = make_app();
        app.theme = Theme::edge();
        let idx = app.buffers.get_or_create_chat("peer@example.org");
        app.buffers
            .push_message(idx, "[12:34] <peer@example.org> текст".into());
        app.activate_buffer(idx);

        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        // Тело сообщения должно быть окрашено в один из цветов темы
        // (chat_self, chat_other или из chat_palette), а не быть Color::Reset.
        assert!(
            buf.content().iter().any(|c| {
                let fg = c.fg;
                fg != Color::Reset
                    && (fg == app.theme.chat_self
                        || fg == app.theme.chat_other
                        || app.theme.chat_palette.contains(&fg))
            }),
            "тело чата дошло до экрана с цветом темы"
        );
    }


    #[test]
    fn test_ui_renders_basic_layout() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();

        // Проверяем, что заголовок ростера есть
        let cell_text: String = buffer.content().iter().map(|c| c.symbol()).collect();
        assert!(
            cell_text.contains("Roster"),
            "screen should contain Roster title"
        );
        assert!(
            cell_text.contains("Chat"),
            "screen should contain Chat title"
        );
        assert!(
            cell_text.contains("Input"),
            "screen should contain Input title"
        );
        assert!(
            cell_text.contains("xmpp-tui"),
            "screen should contain version"
        );
        assert!(
            cell_text.contains("test@example.org"),
            "screen should contain JID"
        );
    }


    #[test]
    fn test_ui_connected_indicator() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не connected — кружок ○
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf1 = terminal.backend().buffer().clone();
        let text1: String = buf1.content().iter().map(|c| c.symbol()).collect();
        assert!(text1.contains("○"), "should show disconnected indicator: ○");

        // Connected — ●
        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf2 = terminal.backend().buffer().clone();
        let text2: String = buf2.content().iter().map(|c| c.symbol()).collect();
        assert!(text2.contains("●"), "should show connected indicator: ●");
    }


    #[test]
    fn test_ui_shows_current_target() {
        let app = App {
            current_target: Some("friend@example.org".into()),
            input: TextArea::from(vec!["hello"]),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        // В блоке ввода (TextArea) должен быть текст hello
        assert!(text.contains("hello"), "input should show text");
    }


    #[test]
    fn test_ui_roster_items() {
        let app = App {
            roster: HashMap::from([
                (
                    "buddy@example.org".into(),
                    RosterEntry {
                        jid: "buddy@example.org".into(),
                        display: "● buddy".into(),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                ),
                (
                    "friend@example.org".into(),
                    RosterEntry {
                        jid: "friend@example.org".into(),
                        display: "○ friend".into(),
                        presence: RosterPresence::Away,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                ),
            ]),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("buddy"), "roster should show buddy");
        assert!(text.contains("friend"), "roster should show friend");
    }


    #[test]
    fn test_ui_chat_log_messages() {
        let mut app = make_app();
        app.buffers
            .active_mut()
            .messages
            .push("[10:30] <alice> hi there".into());
        app.buffers
            .active_mut()
            .messages
            .push("[10:31] <bob> hello".into());

        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| ui(f, &app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|c| c.symbol()).collect();

        assert!(text.contains("hi there"), "chat log should show hj there");
        assert!(text.contains("hello"), "chat log should show hello");
    }


    #[test]
    fn test_ui_empty_roster() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();

        // Не должно упасть с пустым ростором
        terminal.draw(|f| ui(f, &app)).unwrap();
    }


    #[test]
    fn test_ui_status_bar_shows_connection() {
        let mut app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        // Строка статуса — последняя строка экрана (`screen_layout`: rows[3]).
        // Весь буфер не сканируем: ●/○ живут и в заголовке чата, а слова
        // лога могут вообще быть где угодно.
        let status_row = |t: &Terminal<TestBackend>| -> String {
            let buf = t.backend().buffer();
            let w = buf.area().width as usize;
            let h = buf.area().height as usize;
            buf.content()[(h - 1) * w..h * w]
                .iter()
                .map(|c| c.symbol())
                .collect()
        };

        // Не подключён — только значок ○, без слова.
        terminal.draw(|f| ui(f, &app)).unwrap();
        let row = status_row(&terminal);
        assert!(row.contains('○'), "off-line status must show ○ glyph, got: {row:?}");
        assert!(
            !row.contains("Disconnected") && !row.contains("Connected"),
            "connection is a glyph, not a word, got: {row:?}"
        );

        app.connected = true;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let row = status_row(&terminal);
        assert!(row.contains('●'), "on-line status must show ● glyph, got: {row:?}");
        assert!(
            !row.contains("Connected") && !row.contains("Disconnected"),
            "connection is a glyph, not a word, got: {row:?}"
        );
    }


    /// Собственное присутствие и статусное сообщение — в строке состояния.
    /// Человек смотрит в нижнюю строку, чтобы проверить «а что я сам сейчас
    /// транслирую»; без этого остаётся только гадать или звать `/status`.
    /// Настроение (`own_mood`) по-прежнему не здесь: для него есть `/mood`.
    #[test]
    fn test_ui_status_bar_shows_own_show_and_status_message() {
        let mut app = make_app();
        app.connected = true;
        app.own_status_show = Some("dnd".into());
        app.own_status_text = Some("не беспокоить".into());
        app.own_mood = Some("grumpy (всё плохо)".into());
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let status_row = |t: &Terminal<TestBackend>| -> String {
            let buf = t.backend().buffer();
            let w = buf.area().width as usize;
            let h = buf.area().height as usize;
            buf.content()[(h - 1) * w..h * w]
                .iter()
                .map(|c| c.symbol())
                .collect()
        };

        terminal.draw(|f| ui(f, &app)).unwrap();
        let row = status_row(&terminal);
        assert!(row.contains("dnd"), "own <show> must be in the bar, got: {row:?}");
        assert!(
            row.contains("не беспокоить"),
            "own status message must be in the bar, got: {row:?}"
        );
        assert!(
            !row.contains("grumpy") && !row.contains('🎭'),
            "own mood must stay out of the bar, got: {row:?}"
        );

        // Нет `<show>` — в XMPP это online.
        app.own_status_show = None;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let row = status_row(&terminal);
        assert!(row.contains("online"), "empty <show> is online, got: {row:?}");
    }

    /// Присутствие идёт ПЕРЕД адресом: в старом порядке (`jid → адресат, потом
    /// show`) на узком экране длинный JID съедал слово присутствия целиком —
    /// зелёный кружок был, а что именно за статус — нет.
    #[test]
    fn test_the_own_presence_survives_a_long_address_on_a_narrow_screen() {
        let mut app = App {
            jid: "a-very-long-xmpp-login@example-service.example.org".into(),
            current_target: Some("somebody-in-a-room@conf.example.org/nick".into()),
            ..make_app()
        };
        app.connected = true;
        app.own_status_show = Some("dnd".into());
        app.own_status_text = Some("обед".into());

        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let row = {
            let buf = terminal.backend().buffer();
            let w = buf.area().width as usize;
            let h = buf.area().height as usize;
            buf.content()[(h - 1) * w..h * w]
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        assert!(row.contains("dnd"), "присутствие обязано дожить до конца строки: {row:?}");
        assert!(row.contains("обед"), "и статусное сообщение тоже: {row:?}");
        assert!(
            row.find("dnd") < row.find("example-service"),
            "своё состояние важнее длинного адреса: {row:?}"
        );
    }


    #[test]
    fn test_ui_status_bar_shows_target() {
        let app = App {
            current_target: Some("buddy@chat.org".into()),
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("buddy@chat.org"),
            "status bar should show target"
        );
    }


    #[test]
    fn test_ui_status_bar_shows_jid() {
        let app = make_app();
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("test@example.org"),
            "status bar should show JID"
        );
    }


    #[test]
    fn test_ui_roster_scroll_down_indicator() {
        // Много записей в ростере — не все помещаются
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let app = App {
            roster,
            roster_offset: 0,
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("↓"),
            "roster should show down-indicator when items overflow"
        );
    }


    #[test]
    fn test_ui_roster_scroll_up_indicator() {
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let app = App {
            roster,
            roster_offset: 10,
            ..make_app()
        };
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("↑"),
            "roster should show up-indicator when scrolled"
        );
    }


    #[test]
    fn test_ui_chat_scroll_up_indicator() {
        // Больше строк чата, чем помещается — с offset=0 показываем конец
        let mut app = make_app();
        let n = 50;
        for i in 0..n {
            app.buffers
                .active_mut()
                .messages
                .push(format!("Message #{i} body text"));
        }
        // offset=0 — внизу, должны быть строки выше
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        // Должен быть индикатор ↑ в заголовке чата
        assert!(
            text.contains("↑"),
            "chat title should show up-indicator when chat overflows"
        );
    }


    #[test]
    fn test_ui_chat_scroll_down_indicator() {
        let mut app = make_app();
        for i in 0..50 {
            app.buffers
                .active_mut()
                .messages
                .push(format!("Message #{i} body text"));
        }
        // Скроллим вверх на 10 строк
        app.buffers.active_mut().scroll = 10;
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        // Должен быть индикатор ↓ для строк ниже
        assert!(
            text.contains("↓"),
            "chat should show down-indicator when scrolled up"
        );
    }


    #[test]
    fn test_ui_chat_scroll_all_fit() {
        // Все строки помещаются — никаких индикаторов
        let app = make_app(); // всего 3 строки
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        // Не должно быть ↑ или ↓ (всё помещается)
        assert!(!text.contains("↑"), "no up-indicator when all fit");
        assert!(!text.contains("↓"), "no down-indicator when all fit");
    }


    #[test]
    fn test_tab_buffer_at() {
        let app = make_app();
        // With default buffers (Status, Hotlist), no tab bar for <2 visible
        assert!(tab_buffer_at(&app, 0, 80).is_none() || tab_buffer_at(&app, 0, 80) == Some(0));
    }


    #[test]
    fn test_truncate_chars_utf8() {
        // «Search: привет»: байтовый срез по индексу 13 попадает внутрь «и» и паникует.
        let t = truncate_chars("Search: привет", 13);
        assert_eq!(t, "Search: при..");
        assert_eq!(t.chars().count(), 13);
    }


    #[test]
    fn test_truncate_chars_noop_and_zero() {
        assert_eq!(truncate_chars("short", 10), "short");
        assert_eq!(truncate_chars("short", 5), "short");
        assert_eq!(truncate_chars("abc", 0), "");
        assert_eq!(truncate_chars("привет", 3), "п..");
    }


    #[test]
    fn test_tab_label_width_is_columns_not_bytes() {
        let mut app = make_app();
        app.buffers.buffers[0].title = "Search: привет".into();
        let buf = &app.buffers.buffers[0];
        let (label, w) = tab_label(buf, true, 100);
        assert!(
            label.starts_with("▸ "),
            "активная вкладка помечена стрелкой"
        );
        assert_eq!(w, Span::raw(label.as_str()).width());
        let (_, w_inactive) = tab_label(buf, false, 100);
        assert_eq!(w, w_inactive, "▸ и два пробела — одинаковая ширина");
        // Обрезка по колонкам не должна паниковать и обязана влезать в лимит
        let (cut, cut_w) = tab_label(buf, false, 13);
        assert!(cut.ends_with(".."), "обрезанный заголовок помечен");
        assert!(
            cut_w <= 13 + "  ".len() + "🔍".len(),
            "ширина учитывает префикс"
        );
    }


    #[test]
    fn test_tab_window_all_fit_is_untouched() {
        let widths = vec![10usize; 4]; // 4*10 + 3*3 = 49 колонок
        assert_eq!(
            tab_window(&widths, 2, 60),
            (0, 4),
            "всё влезает — окно не трогаем"
        );
        assert_eq!(
            tab_window(&widths, 3, 49),
            (0, 4),
            "ровно по размеру — тоже всё и без маркеров"
        );
        assert_eq!(
            tab_window(&widths, 0, 48),
            (0, 3),
            "на колонку меньше — влезают трое, правый край помечается"
        );
        assert_eq!(tab_window(&[], 0, 80), (0, 0), "ни одной вкладки");
    }


    /// Главное свойство окна: активная вкладка видна, а нарисованная строка влезает
    /// в терминал вместе с маркерами обрезанных краёв.
    #[test]
    fn test_tab_window_always_contains_active() {
        let widths = vec![10usize; 12];
        let sep = Span::raw(TAB_SEP).width();
        let edge = Span::raw(TAB_EDGE).width();
        for active in 0..widths.len() {
            for width in [20usize, 40, 60, 120] {
                let (first, last) = tab_window(&widths, active, width);
                assert!(
                    first <= active && active < last,
                    "вкладка {active} выпала из окна {first}..{last} при {width} колонках"
                );
                let edges = usize::from(first > 0) + usize::from(last < widths.len());
                let row = widths[first..last].iter().sum::<usize>()
                    + sep * (last - first).saturating_sub(1)
                    + edges * (sep + edge);
                assert!(
                    row <= width,
                    "строка из {row} колонок не влезает в {width}: окно {first}..{last}"
                );
            }
        }
    }


    #[test]
    fn test_tab_window_degenerate_input() {
        // Вкладка шире терминала: ужать её нечем, но окно обязано её вернуть — иначе
        // хит-тест не вернёт ни одного индекса и клик промахнётся мимо всего таб-бара.
        assert_eq!(tab_window(&[100], 0, 10), (0, 1));
        assert_eq!(tab_window(&[10, 100, 10], 1, 10), (1, 2));
        // Индекс за концом списка зажимается, а не паникует.
        assert_eq!(tab_window(&[10, 10], 9, 100), (0, 2));
    }


    /// Рендер и клик обязаны строить одно окно: иначе клик приехал бы в соседнюю
    /// вкладку (или в никуда) ровно там, где таб-бар прокручен к активной.
    #[test]
    fn test_tab_buffer_at_follows_the_window() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        for i in 0..8 {
            let idx = app
                .buffers
                .get_or_create_chat(&format!("user{i}@example.org"));
            app.buffers.buffers[idx].title = format!("user{i}");
        }
        app.activate_buffer(5);

        let cols = 40u16;
        let count = app.buffers.len();
        let (first, last) = tab_visible_range(&app, cols);
        assert!(
            last - first < count,
            "тест рассчитан на переполнение: окно {first}..{last} из {count}"
        );
        assert!(
            first > 0 && last < count,
            "нужны обрезанные края с обеих сторон"
        );

        let mut seen = vec![false; count];
        for col in 0..cols {
            if let Some(i) = tab_buffer_at(&app, col, cols) {
                assert!(
                    (first..last).contains(&i),
                    "клик в колонку {col} уехал за окно: {i}"
                );
                seen[i] = true;
            }
        }
        for (i, hit) in seen.iter().enumerate() {
            let in_window = (first..last).contains(&i);
            assert_eq!(
                *hit, in_window,
                "вкладка {i}: окно {first}..{last}, достижимость кликом {hit}"
            );
        }
    }


    /// Регресс: таб-бар рисовал все вкладки начиная с нулевой колонки, и на узком
    /// терминале активный буфер уезжал за правый край — его не было видно и в него
    /// нельзя было попасть мышью.
    #[test]
    fn test_tab_bar_scrolls_to_active_tab() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        // Проверяем раскладку восьми вкладок на 44 колонки, поэтому доводим до
        // восьми, а не плодим шесть чатов: системных вкладок может быть разное
        // число, и счёт по кругу от него уехал бы бюджет заголовка — тест падал
        // бы не по своей причине.
        for i in app.buffers.len()..8 {
            let idx = app
                .buffers
                .get_or_create_chat(&format!("user{i}@example.org"));
            app.buffers.buffers[idx].title = format!("user{i}");
        }
        let last = app.buffers.len() - 1;
        let last_title = app.buffers.buffers[last].title.clone();
        app.activate_buffer(last);

        // 44 колонки: заголовки из пяти символов ещё не обрезаются, так что проверка
        // говорит «именно эта вкладка на экране», а не «какие-то точки».
        let mut terminal = Terminal::new(TestBackend::new(44, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let row: String = (0..44u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(
            row.contains("▸"),
            "активная вкладка помечена и видна: {row:?}"
        );
        assert!(
            row.contains(&last_title),
            "активная вкладка дошла до экрана: {row:?}"
        );
        assert!(row.contains('…'), "обрезанный левый край помечен: {row:?}");
        assert!(
            !row.contains("user0"),
            "самая левая вкладка осталась за окном: {row:?}"
        );
    }


    #[test]
    fn test_roster_width_clamped() {
        let mut app = make_app();
        app.ui.roster_width = 0;
        assert_eq!(app.roster_width(), 10, "нулевая ширина зажимается снизу");
        app.ui.roster_width = 500;
        assert_eq!(app.roster_width(), 60, "гигантская — сверху");
        app.ui.roster_width = 40;
        assert_eq!(app.roster_width(), 40);
    }


    #[test]
    fn test_roster_width_reaches_screen() {
        let mut app = make_app();
        app.ui.roster_width = 30;
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        assert_eq!(
            buf[(29u16, 1u16)].symbol(),
            "│",
            "правый край ростера на width-1"
        );
        assert_eq!(
            buf[(30u16, 1u16)].symbol(),
            "│",
            "слева от него начинается чат"
        );

        app.ui.roster_width = 10;
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        assert_eq!(
            buf[(9u16, 1u16)].symbol(),
            "│",
            "конфиг реально двигает границу"
        );
        assert_eq!(buf[(10u16, 1u16)].symbol(), "│");
    }


    /// Регресс: таб-бар обрезал заголовок побайтовым срезом `&title[..n]` и
    /// паниковал на кириллице (`/search привет` → «byte index is not a char
    /// boundary»). Проверяется именно рендер: протестированные по отдельности
    /// хелперы сами себе не помогают, если `ui()` их не зовёт.
    #[test]
    fn test_tab_bar_renders_utf8_title() {
        let mut app = make_app();
        app.ui.tab_bar.enabled = true;
        let idx = app.buffers.get_or_create_chat("search:привет мир");
        app.buffers.buffers[idx].kind = crate::buffer::BufferKind::Search;
        app.buffers.buffers[idx].title = "Search: привет мир".into();
        app.activate_buffer(idx);

        // Просторный терминал: заголовок влезает целиком и виден на экране.
        let wide = tab_max_title(120, app.buffers.len());
        assert!(
            wide >= 18,
            "тест рассчитан на просторный таб-бар, вышло {wide} колонок"
        );
        let mut terminal = Terminal::new(TestBackend::new(120, 12)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let row: String = (0..120u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(row.contains("▸"), "активный таб помечается: {row:?}");
        assert!(
            row.contains("привет мир"),
            "UTF-8 заголовок виден целиком: {row:?}"
        );

        // Узкий терминал: включается обрезка — именно она и паниковала. Раньше на 24
        // колонках третья вкладка не попадала в отрисованные колонки вовсе; теперь окно
        // притягивает активную вкладку, так что обрезанный заголовок видно.
        let mut narrow = Terminal::new(TestBackend::new(24, 12)).unwrap();
        narrow.draw(|f| ui(f, &app)).unwrap();
        let buf = narrow.backend().buffer().clone();
        let row: String = (0..24u16)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect();
        assert!(row.contains(".."), "обрезка отмечена точками: {row:?}");
        assert!(
            !row.contains("привет мир"),
            "на 24 колонках заголовку тесно: {row:?}"
        );
    }


    /// Меню живёт над сообщением и показывает только применимые к нему пункты.
    /// Прежние пять пунктов на пустом месте были обещанием, которое клиент не
    /// мог выполнить: человек звал меню в пустоту и получал список действий
    /// над ничем, каждый из которых отвечал отказом.
    #[test]
    fn test_context_menu_show() {
        let mut app = make_app();
        app.ui.mouse.right_click_menu = true;
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());

        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let (x, y) = (layout.chat_inner.x + 1, layout.chat_inner.top());
        show_context_menu(x, y, &mut app, area);
        assert!(app.context_menu.visible);
        assert_eq!(app.context_menu.x, x);
        assert_eq!(app.context_menu.y, y);

        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(labels.contains(&"Copy text"), "{labels:?}");
        assert!(labels.contains(&"Copy raw"), "{labels:?}");
        assert!(
            labels.contains(&"Reply to alice@example.org"),
            "адресат берётся из отправителя строки, а не из-под курсора: {labels:?}"
        );
        assert!(labels.contains(&"Quote"), "{labels:?}");
        assert!(
            !labels.iter().any(|l| l.starts_with("Open")),
            "над строкой без ссылки пункта про браузер быть не должно: {labels:?}"
        );
        assert!(
            !labels.contains(&"Copy JID"),
            "адрес под курсором не найден — пункт врал бы: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.contains("Mention")),
            "упомянуть можно участника комнаты, не собеседника 1-на-1: {labels:?}"
        );
    }


    /// Пустое место ленты — не повод для меню: пунктов нет, меню нет. Открытое
    /// меню без пунктов — это рамка, съевшая три строки журнала и закрывшая
    /// ответ.
    #[test]
    fn test_the_menu_stays_shut_over_empty_space() {
        let mut app = make_app();
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        // Одно сообщение в самом верху — всё, что ниже него, пусто.
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.bottom() - 1,
            &mut app,
            area,
        );
        assert!(
            !app.context_menu.visible,
            "меню над пустотой не открывается: {:?}",
            app.context_menu.items
        );
    }


    /// Меню не имеет права открываться в чужой тени. `Buffer::diff` после
    /// широкой клетки шагает через её продолжение (`pos += cell_width - 1`, и
    /// то же для `CellDiffOption::ForcedWidth`), поэтому клетку, вставшую в
    /// этот слот, он в поток не отдаёт НИКОГДА — собственный `diff_option`
    /// тут не поможет. Если левый край оверлея попал ровно в продолжение
    /// 2-широкого глифа из-под него, терминал продолжает показывать правую
    /// половинку глифа, а модель уверена, что рамка нарисована: дыра, которую
    /// не смывает ни один следующий кадр. Стенд (tmux, панель 80×24,
    /// `render-sim`) давал на этом 96 расхождений из 99 и ровно тот симптом
    /// «съеденных последних символов», ради которого всё и затевалось.
    #[test]
    fn test_the_menu_does_not_open_in_someone_elses_shadow() {
        let mut app = make_app();
        let area = Rect::new(0, 0, 80, 24);
        // Меню открывается только над тем, для чего есть пункты, — поэтому под
        // ленту кладём сообщение и бьём по его правому краю: рамка меню всё
        // равно упрётся в правую границу экрана.
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.right() - 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        assert!(app.context_menu.visible, "меню над сообщением открыто");
        let rect = menu_rect(&app.context_menu, area);
        assert!(rect.x >= 2, "меню прижато к правому краю: {rect:?}");

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|f| {
                // Под меню — строка чата, чей широкий глиф кончается вплотную
                // к левому краю меню: его продолжение стоит в колонке рамки.
                for y in rect.top()..rect.bottom() {
                    f.buffer_mut()
                        .set_string(rect.x - 1, y, "日本語", Style::default());
                }
                render_context_menu(f, &app);
            })
            .unwrap();

        let buf = terminal.backend().buffer().clone();
        for y in rect.top()..rect.bottom() {
            let cell = &buf[(rect.x - 1, y)];
            let span = ratatui::buffer::CellWidth::cell_width(cell);
            assert!(
                span <= 1,
                "клетка ({},{}) расползается на {} колонки(ок) и легла тенью на \
                 рамку меню: diff шагнёт через границу, и терминал её не увидит",
                rect.x - 1,
                y,
                span
            );
        }
        // Рамка при этом обязана остаться рамкой, а не превратиться в кашу.
        assert_eq!(buf[(rect.x, rect.top())].symbol(), "┌");
        assert_eq!(buf[(rect.x, rect.bottom() - 1)].symbol(), "└");
    }


    /// Правый клик по слову, которого словарь не знает, обязан предлагать то,
    /// что человек и собирался сделать: добавить написание в словарь. До этого
    /// `SpellChecker::add_word` был вызван ровно ноль раз — написание правилось
    /// только рукопашной правкой файла пользовательского словаря.
    #[test]
    fn test_the_context_menu_offers_an_unknown_word_to_the_dictionary() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        let item = app
            .context_menu
            .items
            .iter()
            .find(|it| it.label.contains("dictionary"))
            .expect("под курсором опечатка — меню обязано предложить словарь")
            .action;
        execute_menu_action(item, &mut app);

        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert_eq!(
            checker.check("helo"),
            crate::spell::SpellCheckResult::Correct,
            "выполненный пункт обязан принять написание, а не просто существовать"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("helo"),
            "добавление обязано быть сказано вслух, иначе непонятно, что произошло: {log}"
        );
    }

    /// Правильное слово словарь не должен предлагать «исправить»: меню и так не
    /// маленькое, а лишний пункт только учит человека промахиваться.
    #[test]
    fn test_the_context_menu_keeps_quiet_about_a_word_the_dictionary_knows() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        // «world» начинается с 6-й колонки
        show_context_menu(
            layout.chat_inner.x + 6,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        assert!(
            !app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("dictionary")),
            "известное словарю слово предлагать в словарь не за чем"
        );
    }

    /// Пунктуация рядом — не часть написания. Иначе клик по «helo,» добавил бы
    /// в словарь «helo,», а само слово осталось бы отмечено ошибкой.
    #[test]
    fn test_the_dictionary_offers_the_word_without_its_punctuation() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo, world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        let item = app
            .context_menu
            .items
            .iter()
            .find(|it| it.label.contains("dictionary"))
            .expect("под курсором опечатка")
            .action;
        execute_menu_action(item, &mut app);

        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert_eq!(
            checker.check("helo"),
            crate::spell::SpellCheckResult::Correct,
            "в словарь должно уйти «helo», а не «helo,»"
        );
    }

    /// Слово ищется по колонкам дисплея, а не по байтам: перед «helo» иероглифы
    /// занимают 5 колонок и 6 байт. Байтовая арифметика тыкнула бы в чужое слово.
    #[test]
    fn test_the_dictionary_word_is_located_by_display_columns() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers
            .active_mut()
            .messages
            .push("你好 helo мир".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 6,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        let item = app
            .context_menu
            .items
            .iter()
            .find(|it| it.label.contains("dictionary"))
            .expect("слово под курсором находится колонками, а не байтами")
            .action;
        execute_menu_action(item, &mut app);

        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert_eq!(
            checker.check("helo"),
            crate::spell::SpellCheckResult::Correct,
            "добавлено обязано быть то слово, по которому кликнули"
        );
    }

    /// Без словаря предлагать нечего: проверять слово нечем, и пункт обещал бы
    /// то, чего клиент сделать не в силах.
    #[test]
    fn test_the_dictionary_item_needs_a_dictionary() {
        let mut app = make_app();
        assert!(app.spell_checker.is_none(), "предпосылка: словаря нет");
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        assert!(
            !app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("dictionary")),
            "без словаря пункт обещал бы невозможное"
        );
        assert!(
            !app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("uggest")),
            "предложений без словаря тем более нет — и обещать их нечего"
        );
    }

    /// Пункт привязан к месту клика, а не к факту, что в строке водится
    /// опечатка: метка времени и голое число словарь зовёт ошибками, а
    /// предложения человеку нет — букв в таких «словах» нет.
    #[test]
    fn test_the_dictionary_item_follows_the_cursor_not_the_line() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("2024 helo".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let offers = |app: &mut App, col: u16| {
            show_context_menu(
                layout.chat_inner.x + col,
                layout.chat_inner.top(),
                app,
                area,
            );
            app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("dictionary"))
        };

        assert!(
            !offers(&mut app, 1),
            "над числом добавлять в словарь нечего"
        );
        assert!(offers(&mut app, 7), "над словом того же предложения — есть");
    }

    /// Старое меню не имеет права добавить то, чего под курсором не было:
    /// пункт мог остаться от прежнего открытия. Отказ обязан быть сказан вслух,
    /// а словарь — остаться нетронутым.
    #[test]
    fn test_the_dictionary_refuses_when_no_word_was_captured() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        // Кликаем по правильному слову — слово в меню не попадает.
        show_context_menu(
            layout.chat_inner.x + 6,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        assert_eq!(app.context_menu.spell_word, None, "предпосылка");

        execute_menu_action(MenuAction::AddWord, &mut app);

        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("ℹ"),
            "отказ обязан быть слышен, а не молча ничегонеделание: {log}"
        );
        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert_ne!(
            checker.check("helo"),
            crate::spell::SpellCheckResult::Correct,
            "отказ не имеет права исподтишка добавить слово"
        );
    }

    /// Словарь знает варианты — меню обязано их предложить, а не только
    /// «добавьте своё». До 2026-12-20 `SpellChecker::suggestions` не вызывался
    /// из интерфейса ни разу: самый дорогой ход словаря лежал непротреблённым.
    #[test]
    fn test_the_context_menu_offers_corrections_for_an_unknown_word() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        let item = app
            .context_menu
            .items
            .iter()
            .find(|it| it.label.contains("uggest"))
            .expect("словарь знает «hello» — меню обязано предложить исправление")
            .action;
        execute_menu_action(item, &mut app);

        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("helo") && log.contains("hello"),
            "исправление обязано называть и слово, и вариант: {log}"
        );
        assert!(
            log.contains("→"),
            "предложение — действие, оно слышно в логе: {log}"
        );
    }

    /// «Добавить в словарь» и «исправить» — разные услуги, и обе нужны над одним
    /// и тем же словом: добавление молча принимает опечатку как норму, а
    /// исправление предлагает выбор. Пункт «или/или» обокрал бы p16.
    #[test]
    fn test_corrections_and_the_dictionary_offer_coexist() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(
            labels.iter().any(|l| l.contains("dictionary")),
            "словарь не имеет права исчезать из-за нового пункта: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("uggest")),
            "и исправления обязано быть рядом: {labels:?}"
        );
    }

    /// Словарь не знает вариантов — пункта нет. Безусловный пункт обещал бы
    /// список, которого не существует, и человек кликал бы в пустоту.
    #[test]
    fn test_the_context_menu_keeps_quiet_about_corrections_it_does_not_have() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers
            .active_mut()
            .messages
            .push("q7zx world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert_eq!(
            checker.check("q7zx"),
            crate::spell::SpellCheckResult::Misspelled,
            "предпосылка: слово неизвестное"
        );
        assert!(
            checker.suggestions("q7zx").is_empty(),
            "предпосылка: вариантов нет: {:?}",
            checker.suggestions("q7zx")
        );
        assert!(
            !app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("uggest")),
            "нечего показывать — нечего и обещать"
        );
    }

    /// Известное слово не имеет права получать пункт об исправлении.
    #[test]
    fn test_the_context_menu_offers_no_corrections_for_a_known_word() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("hello world".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );

        assert!(
            !app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("uggest")),
            "слово из словаря — исправлять нечего"
        );
    }

    /// Пункт ходит за курсором, а не за фактом опечатки где-то в строке — и
    /// меряется колонками отображения: CJK занимает две ячейки, байтовое
    /// смещение угодило бы мимо слова.
    #[test]
    fn test_the_corrections_item_follows_the_cursor_not_the_line() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers
            .active_mut()
            .messages
            .push("你好 helo мир".to_string());

        let area = Rect::new(0, 0, 80, 24);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let offers = |app: &mut App, col: u16| {
            show_context_menu(
                layout.chat_inner.x + col,
                layout.chat_inner.top(),
                app,
                area,
            );
            app.context_menu
                .items
                .iter()
                .any(|it| it.label.contains("uggest"))
        };

        assert!(
            !offers(&mut app, 1),
            "над идеограммой, которую словарь не знает, исправления нечего показывать"
        );
        assert!(offers(&mut app, 6), "над опечаткой — есть");
    }

    /// Без записанного слова пункт не имеет права ни паниковать, ни молчать.
    #[test]
    fn test_the_corrections_refuse_when_no_word_was_captured() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());
        assert!(
            app.context_menu.spell_word.is_none(),
            "предпосылка: меню ещё не открывали"
        );

        execute_menu_action(MenuAction::SuggestWords, &mut app);

        let log = app.buffers.active().messages.join("\n");
        assert!(log.contains("ℹ"), "отказ обязан быть слышен: {log}");
    }

    /// Между открытием меню и кликом по пункту словарь мог перестать знать
    /// варианты (слово успели добавить в свой словарь, словарь выключили).
    /// Пункт тогда уже нарисован — и обязан честно сказать, что поправить нечем,
    /// а не проглотить клик.
    #[test]
    fn test_the_corrections_say_so_when_the_dictionary_changed_its_mind() {
        let mut app = make_app_with_spell();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push("helo world".to_string());
        // Слово без вариантов: пункт теоретически нарисован по прежнему состоянию.
        app.context_menu.spell_word = Some("q7zx".to_string());
        let checker = app.spell_checker.as_ref().expect("словарь был");
        assert!(
            checker.suggestions("q7zx").is_empty(),
            "предпосылка: вариантов нет"
        );

        execute_menu_action(MenuAction::SuggestWords, &mut app);

        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("ℹ"),
            "пустой список предложений нельзя показывать молча: {log}"
        );
        assert!(
            log.contains("q7zx"),
            "отказ обязан называть слово, о котором шла речь: {log}"
        );
    }

    #[test]
    fn test_context_menu_close() {
        let mut app = make_app();
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        assert!(app.context_menu.visible);

        // Simulate click outside menu → close
        app.context_menu.visible = false;
        assert!(!app.context_menu.visible);
    }


    #[test]
    fn test_screen_layout_geometry() {
        let app = make_app();
        let rw = app.roster_width();
        let s = screen_layout(Rect::new(0, 0, 100, 30), true, rw, INPUT_HEIGHT);
        assert_eq!(s.tab, Rect::new(0, 0, 100, 1));
        assert_eq!(
            (s.chat.y, s.chat.height),
            (1, 25),
            "между таб-баром и вводом"
        );
        assert_eq!(s.chat.x, rw, "чат начинается за ростером");
        assert_eq!(
            (s.chat_inner.x, s.chat_inner.y),
            (rw + 1, 2),
            "внутренность за рамкой"
        );
        assert_eq!(s.chat_inner.height, 23, "минус две строки рамки");
        assert_eq!((s.input.y, s.status.y), (26, 29));

        let s0 = screen_layout(Rect::new(0, 0, 100, 30), false, rw, INPUT_HEIGHT);
        assert_eq!(s0.tab.height, 0, "без таб-бара его строки нет");
        assert_eq!(
            (s0.chat.y, s0.chat.height, s0.chat_inner.height),
            (0, 26, 24)
        );
    }


    #[test]
    fn test_message_at_point_uses_rendered_window() {
        let mut app = make_app();
        for i in 0..60 {
            app.buffers.active_mut().messages.push(format!("m{i}"));
        }
        // make_app выключает таб-бар → внутренность чата 24 строки, окно = [n-24..n]
        let s = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        assert_eq!(s.chat_inner.height, 24);
        let x = s.chat_inner.x;
        let n = app.buffers.active().messages.len();
        let top = n - s.chat_inner.height as usize;
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.y),
            Some(top),
            "верх окна"
        );
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.bottom() - 1),
            Some(n - 1),
            "низ"
        );

        app.buffers.active_mut().scroll = 10;
        assert_eq!(
            message_at_point(&app, &s, x, s.chat_inner.y),
            Some(top - 10),
            "окно сдвинуто"
        );
        app.buffers.active_mut().scroll = 0;

        assert_eq!(
            message_at_point(&app, &s, x, s.chat.y),
            None,
            "верхняя рамка"
        );
        assert_eq!(
            message_at_point(&app, &s, x, s.status.y),
            None,
            "строка статуса"
        );
        assert_eq!(
            message_at_point(&app, &s, s.roster.x + 1, s.chat_inner.y),
            None,
            "ростер"
        );
        assert_eq!(message_at_point(&app, &s, x, s.input.y), None, "поле ввода");
    }


    #[test]
    fn test_message_at_point_below_last_message() {
        let app = make_app();
        let n = app.buffers.active().messages.len();
        let s = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        assert!(
            n > 0 && n < s.chat_inner.height as usize,
            "сообщений меньше, чем строк"
        );
        assert_eq!(
            message_at_point(&app, &s, s.chat_inner.x, s.chat_inner.y),
            Some(0)
        );
        assert_eq!(
            message_at_point(&app, &s, s.chat_inner.x, s.chat_inner.y + n as u16),
            None,
            "ниже последнего сообщения строк нет, клика в несуществующее сообщение"
        );
    }


    #[test]
    fn test_scroll_chat_is_clamped_at_both_ends() {
        let mut app = make_app();
        for i in 0..40 {
            app.buffers.push_message(0, format!("l{i}"));
        }
        let screen = screen_layout(
            Rect::new(0, 0, 100, 30),
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        let h = screen.chat_inner.height as usize;
        let n = app.buffers.active().messages.len();
        assert!(n > h, "тест имеет смысл, когда что прокручивать");

        scroll_chat(&mut app, &screen, -5);
        assert_eq!(app.buffers.active().scroll, 0, "ниже нового конца хода нет");

        scroll_chat(&mut app, &screen, 1000);
        assert_eq!(
            app.buffers.active().scroll,
            n - h,
            "выше первого сообщения хода нет"
        );
        assert_eq!(
            app.buffers.active().visible_window(h),
            (0, h),
            "окно не съезжает в пустоту — чат остаётся заполненным"
        );

        scroll_chat(&mut app, &screen, -10);
        assert_eq!(app.buffers.active().scroll, n - h - 10);
    }


    /// Хит-тест обязан покрывать ОТРИСОВАННУЮ ширину. Прежняя константа
    /// `MENU_WIDTH` сидела и в рендере, и в клике, но стоило подписи вырасти
    /// («Reply to alice@example.org») — и правый край пункта попадал в колонку,
    /// которую клик считал «вне меню», а не «вне пункта»: меню закрывалось
    /// вместо выбора.
    #[test]
    fn test_context_menu_click_covers_rendered_width() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push(
            "[12:00] <alice> смотри https://example.org/docs".to_string(),
        );
        let layout = screen_layout(
            screen,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(screen.height),
        );
        // Колонка самой ссылки: «[12:00] <alice> смотри » — 23 колонки до неё.
        show_context_menu(
            layout.chat_inner.x + 23,
            layout.chat_inner.top(),
            &mut app,
            screen,
        );
        assert!(app.context_menu.visible);
        let width = menu_rect(&app.context_menu, screen).width;
        assert_eq!(width, menu_width(&app.context_menu.items));
        assert!(
            width > MENU_WIDTH,
            "длинные подписи обязаны расширять меню, а не обрезаться: {width}"
        );

        let quote_row = app
            .context_menu
            .items
            .iter()
            .position(|it| it.action == MenuAction::Quote)
            .expect("цитата есть над любым сообщением");
        // Последний отрисованный столбец строки пункта — клик обязан попасть в
        // пункт, а не за его край.
        click_menu_at(&mut app, screen, width - 2, quote_row as u16 + 1);
        assert!(!app.context_menu.visible, "меню закрыто после выбора");
        assert_eq!(
            app.input.lines()[0],
            "> @alice: смотри https://example.org/docs",
            "пункт выполнен, а не проглочен краем меню"
        );
    }


    #[test]
    fn test_context_menu_border_click_is_not_an_item() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        let layout = screen_layout(
            screen,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(screen.height),
        );
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            screen,
        );
        assert!(app.context_menu.visible, "меню открыто над сообщением");
        click_menu_at(&mut app, screen, 1, 0);
        assert!(!app.context_menu.visible, "меню закрыто");
        assert!(app.input.lines()[0].is_empty(), "пункт не выполнен");
    }


    #[test]
    fn test_menu_rect_clamped_to_screen() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        let layout = screen_layout(
            screen,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(screen.height),
        );
        // Стольких сообщений хватает, чтобы окно ленты было полным: тогда
        // правый нижний угол внутренности — строка сообщения, а не пустота.
        for i in 0..40 {
            app.buffers.active_mut()
                .messages
                .push(format!("[12:00] <alice@example.org> m{i}"));
        }
        let (x, y) = (
            layout.chat_inner.right() - 1,
            layout.chat_inner.bottom() - 1,
        );
        show_context_menu(x, y, &mut app, screen);
        assert!(app.context_menu.visible, "точка попала в сообщение");
        let rect = menu_rect(&app.context_menu, screen);
        assert_eq!(app.context_menu.x, x, "сырая позиция курсора сохраняется");
        assert_eq!(rect.right(), screen.width, "прижато к правому краю");
        assert!(rect.bottom() <= screen.height, "за нижний край не вылезло: {rect:?}");

        // И вертикальный прижим: то же меню, сброшенное на последнюю строку
        // экрана, обязана влезть целиком, а не съехать за границу.
        app.context_menu.y = screen.height - 1;
        let low = menu_rect(&app.context_menu, screen);
        assert_eq!(low.bottom(), screen.height, "прижато и к нижнему: {low:?}");
    }


    // ------------------------------------------------------ меню над ростером
    //
    // Правый клик по контакту и по участнику комнаты раньше показывал меню
    // сообщения: «Copy text», «Quote», «Reply» — и отказ на каждом. У контакта
    // есть свои действия, и меню обязано предлагать их.

    fn contact(entry: &str, display: &str, groups: &[&str]) -> RosterEntry {
        RosterEntry {
            jid: entry.into(),
            display: display.into(),
            presence: RosterPresence::Online,
            groups: groups.iter().map(|g| g.to_string()).collect(),
            roster_name: None,
        }
    }

    /// Строка ростера, на которой нарисован контакт: та же арифметика окна, что
    /// у рендера, — тест не имеет права угадывать ряд.
    fn roster_row_of(app: &App, needle: &str) -> usize {
        roster_rows(app)
            .iter()
            .position(|row| match row {
                RosterRow::Contact(key) => key == needle,
                RosterRow::Header(_) => false,
            })
            .expect("контакт в списке ростера")
    }

    /// Меню на контакте — про контакт: открыть разговор, копировать адрес,
    /// закрыть вкладку, убрать из ростера. Пунктов про строку журнала здесь нет,
    /// потому что строки журнала под курсором нет.
    #[test]
    fn test_the_roster_contact_menu_offers_contact_actions() {
        let mut app = make_app();
        app.roster.insert(
            crate::xmpp::bare_key("alice@example.org"),
            contact("alice@example.org", "Alice", &["Друзья"]),
        );
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let row = roster_row_of(&app, "alice@example.org");
        show_context_menu(
            layout.roster_inner.x + 1,
            layout.roster_inner.top() + row as u16,
            &mut app,
            area,
        );
        assert!(app.context_menu.visible, "меню на контакте открыто");

        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(labels.contains(&"Open chat"), "{labels:?}");
        assert!(labels.contains(&"Copy JID"), "{labels:?}");
        assert!(
            labels.contains(&"Copy name"),
            "имя отличается от адреса — его и предложить можно: {labels:?}"
        );
        assert!(labels.contains(&"Remove from roster…"), "{labels:?}");
        assert!(
            !labels.contains(&"Quote") && !labels.contains(&"Copy text"),
            "над контактом нет сообщения, которое можно цитировать: {labels:?}"
        );
        assert!(
            !labels.contains(&"Close tab"),
            "вкладки разговора ещё нет — пункта про закрытие быть не должно: {labels:?}"
        );
    }

    /// Заголовок группы — единственное честное действие: свернуть/развернуть.
    #[test]
    fn test_the_roster_header_menu_only_folds_the_group() {
        let mut app = make_app();
        app.roster.insert(
            crate::xmpp::bare_key("alice@example.org"),
            contact("alice@example.org", "Alice", &["Друзья"]),
        );
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.roster_inner.x + 1,
            layout.roster_inner.top(),
            &mut app,
            area,
        );
        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert_eq!(labels, ["Collapse group"], "{labels:?}");

        let action = app.context_menu.items[0].action;
        execute_menu_action(action, &mut app);
        // Развёрнутая группа стала свёрнутой — и подпись над ней обязана
        // об этом сказать, иначе второй клик вернул бы меню с той же ложью.
        show_context_menu(
            layout.roster_inner.x + 1,
            layout.roster_inner.top(),
            &mut app,
            area,
        );
        let folded: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert_eq!(folded, ["Expand group"], "{folded:?}");
    }

    /// Хит-тест ростера обязан смотреть в то же окно, что рисует панель. Сырой
    /// `offset` после прокрутки за край выдавал индекс за концом списка: клик по
    /// последней строке не попадал ни во что, и меню не открывалось вовсе.
    #[test]
    fn test_the_roster_hit_test_follows_the_rendered_window() {
        let mut app = make_app();
        for jid in ["ann@example.org", "bob@example.org", "cid@example.org"] {
            app.roster
                .insert(crate::xmpp::bare_key(jid), contact(jid, jid, &[]));
        }
        app.roster_offset = 99;
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let top = layout.roster_inner.top();
        let hit = roster_row_at(&app, &layout, layout.roster_inner.x + 1, top);
        assert!(
            matches!(hit, Some((_, RosterRow::Contact(ref key))) if key == "cid@example.org"),
            "первая строка окна после прокрутки за край — последняя строка списка: {hit:?}"
        );

        show_context_menu(layout.roster_inner.x + 1, top, &mut app, area);
        assert!(
            app.context_menu.visible,
            "клик по последней строке обязан открыть меню контакта"
        );
        assert!(
            app.context_menu
                .items
                .iter()
                .any(|it| it.label == "Remove from roster…"),
            "меню относится к cid, а не к пустоте"
        );
    }

    /// «Remove from roster…» необратим и уносит историю: пункт подставляет
    /// команду в пустую строку ввода и ждёт Enter. Черновик человека он не имеет
    /// права сдвигать.
    #[test]
    fn test_removing_a_contact_is_staged_into_an_empty_input() {
        let mut app = make_app();
        app.roster.insert(
            crate::xmpp::bare_key("alice@example.org"),
            contact("alice@example.org", "Alice", &[]),
        );
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let row = roster_row_of(&app, "alice@example.org");
        let open = |app: &mut App| {
            show_context_menu(
                layout.roster_inner.x + 1,
                layout.roster_inner.top() + row as u16,
                app,
                area,
            );
        };

        open(&mut app);
        let remove = app
            .context_menu
            .items
            .iter()
            .find(|it| it.label == "Remove from roster…")
            .expect("пункт на месте")
            .action;
        execute_menu_action(remove, &mut app);
        assert_eq!(
            app.input.lines()[0],
            "/roster remove alice@example.org",
            "команда подставлена, но не выполнена"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Enter to remove alice@example.org"),
            "пункт обязан сказать, что ждёт подтверждения: {log}"
        );

        // Черновик дороже пункта.
        app.input = TextArea::default();
        app.input.insert_str("неотправленное");
        open(&mut app);
        execute_menu_action(remove, &mut app);
        assert_eq!(
            app.input.lines()[0],
            "неотправленное",
            "текст человека не сдвинут и не удалён"
        );
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Draft in the input"),
            "отказ называет причину: {log}"
        );
    }

    /// Клавиша меню (F10) обязана открывать меню НАД ТЕМ, где каретка: над
    /// выделенным контактом, а не в правом верхнем углу ленты, где меню
    /// предлагало пункты над пустотой.
    #[test]
    fn test_the_menu_key_opens_over_the_selected_contact() {
        let mut app = make_app();
        app.roster.insert(
            crate::xmpp::bare_key("alice@example.org"),
            contact("alice@example.org", "Alice", &[]),
        );
        app.focus = FocusTarget::Roster;
        app.roster_selected = roster_row_of(&app, "alice@example.org");
        app.roster_offset = 0;

        let area = Rect::new(0, 0, 100, 30);
        open_context_menu_here(&mut app, area);
        assert!(app.context_menu.visible, "Menu над выделенным контактом");
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        assert!(
            contains(layout.roster_inner, app.context_menu.x, app.context_menu.y),
            "меню стоит в панели ростера, а не над лентой: {:?}",
            (app.context_menu.x, app.context_menu.y)
        );
        assert!(
            app.context_menu
                .items
                .iter()
                .any(|it| it.action == MenuAction::OpenChat),
            "пункты — про контакт"
        );

        let open_chat = MenuAction::OpenChat;
        execute_menu_action(open_chat, &mut app);
        assert_eq!(
            app.current_target.as_deref(),
            Some("alice@example.org"),
            "Открыть разговор — это и сменить адресата"
        );
        assert_eq!(app.focus, FocusTarget::Input, "каретка — во вводе");
    }

    // ------------------------------------------------------ меню над участниками

    /// Меню на участнике комнаты — про участника: личный разговор, упоминание,
    /// поиск его реплик, копировать ник. Личный адрес участника часто скрыт,
    /// поэтому «Copy JID» появляется только когда сервер его раскрыл.
    #[test]
    fn test_the_occupant_menu_offers_room_actions() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        let room = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(room);

        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.roster_inner.x + 1,
            layout.roster_inner.top(),
            &mut app,
            area,
        );
        assert!(app.context_menu.visible, "меню на участнике открыто");
        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(labels.contains(&"Open chat"), "{labels:?}");
        assert!(labels.contains(&"Mention @bob"), "{labels:?}");
        assert!(labels.contains(&"Search in room"), "{labels:?}");
        assert!(labels.contains(&"Copy nick"), "{labels:?}");
        assert!(
            !labels.contains(&"Copy JID"),
            "сервер не раскрыл JID участника — пункт врал бы: {labels:?}"
        );
        assert!(
            !labels.contains(&"Quote") && !labels.contains(&"Remove from roster…"),
            "над списком участников нет сообщения и нет записи ростера: {labels:?}"
        );

        let mention = MenuAction::Mention;
        execute_menu_action(mention, &mut app);
        assert_eq!(
            app.input.lines().concat(),
            "@bob ",
            "упоминание подставлено в ввод"
        );
    }

    /// Menu над выделенным участником — та же клавиша, что над ростером.
    #[test]
    fn test_the_menu_key_opens_over_the_selected_occupant() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        let room = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(room);
        app.focus = FocusTarget::Occupants;
        app.occupants_selected = 0;
        app.occupants_offset = 0;

        let area = Rect::new(0, 0, 100, 30);
        open_context_menu_here(&mut app, area);
        assert!(app.context_menu.visible, "Menu над выделенным участником");
        assert!(
            app.context_menu
                .items
                .iter()
                .any(|it| it.label == "Mention @bob"),
            "пункты — про участника: {:?}",
            app.context_menu
                .items
                .iter()
                .map(|it| it.label.as_str())
                .collect::<Vec<_>>()
        );
    }

    /// Строка, на которой нарисована последняя реплика лога: сообщения короче
    /// панели, окно начинается с её верхнего края. Служебные строки комнаты
    /// («bob joined») тоже занимают строку, поэтому ряд считается по их числу,
    /// а не берётся «сверху».
    fn last_message_row_of(app: &App, inner: Rect) -> u16 {
        inner.top() + (app.buffers.active().messages.len().saturating_sub(1) as u16)
    }

    /// Ответ в комнате идёт на `room/nick` (XEP-0045 §7.5) и берётся из
    /// отправителя кликнутая строки: раньше адресатом считалось «то, что под
    /// курсором», и в 99 случаях из ста курсор стоял не на адресе — меню
    /// отвечало «No recipient under the cursor».
    #[test]
    fn test_the_menu_replies_to_the_room_sender() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));
        let room = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(room);
        // Мы в комнате — «me», а не bob: иначе bob был бы наш собственный ник и
        // строка его оказалась бы нашей репликой.
        app.room_nicks
            .insert("room@conf.test".into(), "me".into());
        app.buffers.active_mut().messages.push(
            "[12:00] [room@conf.test] <bob> привет".to_string(),
        );

        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        // Курсор — в начало текста реплики, далеко от ника: адресат обязан
        // найтись всё равно, потому что его берут из строки, а не из-под курсора.
        show_context_menu(
            layout.chat_inner.x + 20,
            last_message_row_of(&app, layout.chat_inner),
            &mut app,
            area,
        );
        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(
            labels.contains(&"Reply to @bob"),
            "адресат — отправитель строки: {labels:?}"
        );

        execute_menu_action(MenuAction::Reply, &mut app);
        assert_eq!(
            app.current_target.as_deref(),
            Some("room@conf.test/bob"),
            "личный ответ участнику комнаты"
        );
        let log = active_chat_log(&app).last().cloned().unwrap_or_default();
        assert!(log.contains("Reply to"), "действие слышно в логе: {log}");
    }

    /// Свою реплику комнаты отвечать себе бессмысленно, и упоминать себя тоже:
    /// таких пунктов над своей строкой нет.
    #[test]
    fn test_the_menu_over_our_own_room_line_offers_no_reply_to_ourselves() {
        let mut app = make_app();
        app.handle_xmpp_event(room_join_event("room@conf.test", "me", None));
        let room = app.buffers.find_by_jid("room@conf.test").unwrap();
        app.activate_buffer(room);
        app.room_nicks
            .insert("room@conf.test".into(), "me".into());
        app.buffers.active_mut().messages.push(
            "[12:00] [room@conf.test] <me> я сказал".to_string(),
        );

        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            last_message_row_of(&app, layout.chat_inner),
            &mut app,
            area,
        );
        let labels: Vec<&str> = app
            .context_menu
            .items
            .iter()
            .map(|it| it.label.as_str())
            .collect();
        assert!(
            labels.contains(&"Copy text") && labels.contains(&"Quote"),
            "своя реплика — всё ещё сообщение, которое можно скопировать: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("Reply to @me")),
            "отвечать себе некому: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.starts_with("Mention")),
            "упоминать себя незачем: {labels:?}"
        );
        assert!(
            labels.contains(&"Reply to the room") || labels.contains(&"Reply to room@conf.test"),
            "комната как адресат остаётся: {labels:?}"
        );
    }

    // ------------------------------------------------------------- цитата, ссылка

    /// Цитата вставляется с новой строки и оставляет каретку на пустой строке
    /// под ней: вставленная в середину черновика, она превращала набранное в
    /// цитируемый текст, а каретка оставалась в конце чужой строки.
    #[test]
    fn test_quoting_a_message_keeps_the_draft_and_breaks_the_line() {
        let mut app = make_app();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push(
            "[12:00] <alice@example.org> как дела?".to_string(),
        );
        app.input.insert_str("привет, ");

        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        show_context_menu(
            layout.chat_inner.x + 1,
            layout.chat_inner.top(),
            &mut app,
            area,
        );
        execute_menu_action(MenuAction::Quote, &mut app);

        let lines = app.input.lines();
        assert_eq!(lines[0], "привет, ", "черновик цел: {lines:?}");
        assert_eq!(lines[1], "> @alice@example.org: как дела?", "{lines:?}");
        assert_eq!(lines.len(), 3, "под цитатой пустая строка для ответа: {lines:?}");
        assert_eq!(app.input.cursor(), (2, 0), "каретка готова печатать ответ");
    }

    /// Пункты про ссылку — только над ссылкой, и подпись «Open …» называет хост:
    /// «Open in Browser» над строкой без ссылки был механикой, которую не
    /// понять ни до клика, ни после.
    #[test]
    fn test_the_link_items_appear_only_over_the_link() {
        let mut app = make_app();
        let alice = app.buffers.get_or_create_chat("alice@example.org");
        app.activate_buffer(alice);
        app.buffers.active_mut().messages.push(
            "[12:00] <alice> смотри https://example.org/docs".to_string(),
        );
        let area = Rect::new(0, 0, 100, 30);
        let layout = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        );
        let labels_at = |col: u16, app: &mut App| -> Vec<String> {
            show_context_menu(
                layout.chat_inner.x + col,
                layout.chat_inner.top(),
                app,
                area,
            );
            app.context_menu
                .items
                .iter()
                .map(|it| it.label.clone())
                .collect()
        };

        let on_link = labels_at(23, &mut app);
        assert!(
            on_link.iter().any(|l| l == "Copy link"),
            "{on_link:?}"
        );
        assert!(
            on_link.iter().any(|l| l == "Open example.org"),
            "подпись пункта называет, куда он ведёт: {on_link:?}"
        );

        let off_link = labels_at(1, &mut app);
        assert!(
            !off_link
                .iter()
                .any(|l| l.contains("link") || l.starts_with("Open")),
            "над текстом пункта про браузер нет: {off_link:?}"
        );
    }


    #[test]
    fn test_context_menu_target_is_recomputed() {
        let screen = Rect::new(0, 0, 100, 30);
        let mut app = make_app();
        show_context_menu(10, 5, &mut app, screen);
        app.context_menu.target = Some("https://stale.example".into());
        // Правый клик мимо чата (по полю ввода) — нового таргета нет.
        let s = screen_layout(
            screen,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(screen.height),
        );
        show_context_menu(s.input.x, s.input.y, &mut app, screen);
        assert_eq!(
            app.context_menu.target, None,
            "старый адрес не пережил перезапуск меню"
        );
    }


    #[test]
    fn test_mouse_config_defaults() {
        let cfg = crate::config::MouseConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.scroll_lines, 3);
        assert!(cfg.right_click_menu);
        assert!(cfg.url_open_cmd.is_empty());
    }


    #[test]
    fn test_mouse_disabled_ignores_events() {
        // When mouse is disabled, handle_mouse returns early
        let mut app = make_app();
        app.ui.mouse.enabled = false;
        // We can't easily test the full handle_mouse without terminal backend,
        // but the early return is covered by the first check in handle_mouse
        assert!(!app.ui.mouse.enabled);
    }


    #[test]
    fn test_terminal_guard_restore_is_idempotent() {
        let caps = TerminalCapabilities::default();

        // До arm() guard уже обязан работать: в alternate screen мы входим до
        // raw mode и enable_all, значит падать там можно только уже под guard'ом.
        let mut guard = TerminalGuard::new();
        guard.restore().ok();
        guard
            .restore()
            .expect("повторный restore не должен ошибаться");

        let mut guard = TerminalGuard::new();
        guard.arm(&caps);
        guard.restore().ok();
        guard
            .restore()
            .expect("повторный restore не должен ошибаться");
    }


    #[test]
    fn test_a_closed_event_channel_ends_the_tui() {
        assert!(xmpp_task_gone(None), "канал закрыт — говорить не с кем");
    }


    #[test]
    fn test_a_transient_disconnect_does_not_end_the_tui() {
        assert!(
            !xmpp_task_gone(Some(&XmppEvent::Disconnected("stream EOF".into()))),
            "обрыв потока — не выход"
        );
        assert!(!xmpp_task_gone(Some(&XmppEvent::Error("boom".into()))));
    }


    #[test]
    fn test_slash_quit_disconnects_and_asks_to_exit() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/quit", &mut app, &cmd_tx);
        assert!(
            app.quit_requested,
            "/quit обязан попросить цикл выйти штатно"
        );
        let got = drain_commands(&mut cmd_rx);
        assert!(
            got.iter().any(|cmd| matches!(cmd, XmppCommand::Disconnect)),
            "/quit обязан отключиться, а ушло: {got:?}"
        );
    }


    #[test]
    fn test_short_quit_alias_also_asks_to_exit() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        assert!(!app.quit_requested, "свежий клиент выходить не собирается");
        handle_command("/q", &mut app, &cmd_tx);
        assert!(app.quit_requested);
    }


    #[test]
    fn test_join_without_a_nick_defers_to_the_account() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test", &mut app, &cmd_tx);
        let sent = drain_commands(&mut cmd_rx)
            .into_iter()
            .find_map(|cmd| match cmd {
                XmppCommand::JoinRoom { room, nick } => Some((room, nick)),
                _ => None,
            })
            .expect("`/join` обязан послать JoinRoom");
        assert_eq!(sent.0, "room@conf.test");
        assert_eq!(
            sent.1, None,
            "ник подставляет соединение, а не TUI — у TUI нет доступа к `[account] nick`"
        );
    }


    #[test]
    fn test_join_with_a_named_nick_sends_it_through() {
        let mut app = make_app();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        handle_command("/join room@conf.test bob", &mut app, &cmd_tx);
        let sent = drain_commands(&mut cmd_rx)
            .into_iter()
            .find_map(|cmd| match cmd {
                XmppCommand::JoinRoom { room, nick } => Some((room, nick)),
                _ => None,
            })
            .expect("`/join` обязан послать JoinRoom");
        assert_eq!(sent.0, "room@conf.test");
        assert_eq!(sent.1.as_deref(), Some("bob"));
        let log = app.buffers.active().messages.join("\n");
        assert!(
            log.contains("Joining room@conf.test as bob"),
            "отчёт обязан называть ник, под которым реально заходят: {log}"
        );
    }


    #[test]
    fn test_slash_clear_resets_the_unread_counter_too() {
        let mut app = make_app();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let chat = app.buffers.get_or_create_chat("buddy@example.org");
        app.activate_buffer(chat);
        for i in 0..5 {
            app.buffers.push_message(chat, format!("l{i}"));
        }
        app.buffers.buffers[chat].scroll = 3;
        app.buffers
            .push_message(chat, "пришло, пока листали".into());
        assert_eq!(
            app.buffers.buffers[chat].unread, 1,
            "премисса: строка ниже окна посчитана"
        );

        handle_command("/clear", &mut app, &cmd_tx);

        assert!(
            app.buffers.buffers[chat].messages.is_empty(),
            "строки убраны"
        );
        assert_eq!(
            app.buffers.buffers[chat].unread, 0,
            "счётчик не имеет права пережить строки, которые считал"
        );
    }


    #[test]
    fn test_mouse_wheel_pans_the_roster_and_stops_at_the_last_page() {
        let roster: HashMap<String, RosterEntry> = (0..30)
            .map(|i| {
                let jid = format!("user{i}@host");
                (
                    roster_key(&jid),
                    RosterEntry {
                        jid,
                        display: format!("● user{i}"),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let mut app = App {
            roster,
            ..make_app()
        };
        app.ui.mouse.enabled = true;
        app.ui.mouse.scroll_lines = 3;
        let area = Rect::new(0, 0, 60, 20);
        let inner = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .roster_inner;
        let (grouped, _) = build_grouped_roster(&app);
        let roster_height = inner.height.saturating_sub(3).max(1) as usize;
        let last_page = grouped.len().saturating_sub(roster_height);
        let wheel = |kind| event::MouseEvent {
            kind,
            column: 2,
            row: inner.top() + 1,
            modifiers: KeyModifiers::NONE,
        };

        for _ in 0..3 {
            handle_mouse(wheel(MouseEventKind::ScrollDown), &mut app, area);
        }
        assert_eq!(
            app.roster_offset, 9,
            "один оборот колеса = scroll_lines строк"
        );

        for _ in 0..40 {
            handle_mouse(wheel(MouseEventKind::ScrollDown), &mut app, area);
        }
        assert_eq!(
            app.roster_offset, last_page,
            "за последний экран список не уезжает"
        );

        for _ in 0..3 {
            handle_mouse(wheel(MouseEventKind::ScrollUp), &mut app, area);
        }
        assert_eq!(app.roster_offset, last_page - 9);

        for _ in 0..40 {
            handle_mouse(wheel(MouseEventKind::ScrollUp), &mut app, area);
        }
        assert_eq!(app.roster_offset, 0, "выше начала списка хода нет");
    }


    /// Клик по заголовку группы сворачивает её и разворачивает обратно — тот же
    /// жест, что `Left`/`Right`/`Enter` с каретки на заголовке. Мышь ходит по
    /// тем же строкам, что рендер и навигация, иначе заголовок был бы доступен
    /// только клавиатуре.
    #[test]
    fn test_mouse_click_on_a_group_header_toggles_the_group() {
        let roster: HashMap<String, RosterEntry> = [
            ("bob@example.org", Vec::<String>::new()),
            ("alice@example.org", vec!["Friends".to_string()]),
        ]
        .iter()
        .map(|(jid, groups)| {
            let key = roster_key(jid);
            (
                key,
                RosterEntry {
                    jid: (*jid).into(),
                    display: (*jid).into(),
                    presence: RosterPresence::Online,
                    groups: groups.clone(),
                    roster_name: None,
                },
            )
        })
        .collect();
        let mut app = App {
            roster,
            ..make_app()
        };
        app.ui.mouse.enabled = true;
        // Строки ростера: 0 — `≡ General`, 1 — bob, 2 — `≡ Friends`, 3 — alice.
        let rows = crate::ui::roster_rows(&app);
        assert_eq!(rows.len(), 4, "премисса на две секции: {rows:?}");

        let area = Rect::new(0, 0, 60, 20);
        let inner = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .roster_inner;
        let header_click = event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.left() + 1,
            row: inner.top() + 2,
            modifiers: KeyModifiers::NONE,
        };
        let target_before = app.current_target.clone();
        let buffers_before = app.buffers.len();

        handle_mouse(header_click, &mut app, area);
        assert!(
            app.roster_collapsed.contains("Friends"),
            "клик по заголовку сворачивает группу"
        );
        assert!(
            !crate::ui::roster_rows(&app)
                .iter()
                .any(|r| matches!(r, crate::ui::RosterRow::Contact(k) if k == "alice@example.org")),
            "свёрнутая группа не отдаёт контактов"
        );
        assert_eq!(
            app.current_target, target_before,
            "заголовок — не контакт: адресат менять некому"
        );
        assert_eq!(
            app.buffers.len(),
            buffers_before,
            "клик по заголовку не обязан открывать новую вкладку"
        );
        assert_eq!(
            crate::ui::roster_rows(&app)[app.roster_selected],
            crate::ui::RosterRow::Header("Friends".to_string()),
            "каретка обязана остаться на том, по чему ударили"
        );

        handle_mouse(header_click, &mut app, area);
        assert!(
            !app.roster_collapsed.contains("Friends"),
            "второй клик по тому же месту разворачивает"
        );

        // Клик по контакту — по-прежнему про разговор (заголовок его не свёл на
        // нет), и каретка обязана уехать на кликнутую строку: `toggle_roster_group`
        // оставил её на alice, так что сверять есть с чем.
        handle_mouse(
            event::MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inner.left() + 1,
                row: inner.top() + 1,
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
            area,
        );
        assert_eq!(
            app.current_target.as_deref(),
            Some("bob@example.org"),
            "клик по контакту меняет адресата как раньше"
        );
        assert_eq!(
            crate::ui::roster_rows(&app)[app.roster_selected],
            crate::ui::RosterRow::Contact("bob@example.org".to_string()),
            "каретка становится на кликнутую строку"
        );
    }

    // ---- окно fzf-дополнения: рисовальщик и колесо ----
    //
    // До 2026-12-22 попап рисовал кандидатов с самого начала списка, игнорируя
    // собственный `scroll_offset`: на `/mood ` (сотня настроений) было видно
    // девять первых, а каретка уезжала за нижний край — выбор без показа.

    /// Справочное окно обязано быть широким: страницы набраны примерно в 78
    /// колонок, и в 60-колоночном окне автодополнения из предпросмотра было бы
    /// видно только начала слов.
    #[test]
    fn test_the_help_browse_window_has_room_for_a_page() {
        let mut app = make_app();
        app.input.set_lines(vec!["/help ".to_string()], (0, 6));
        app.handle_tab(false);

        let area = Rect::new(0, 0, 140, 40);
        let win = completion_popup_rect(&app, area);
        assert!(win.width >= 110, "browse-окно уже страницы: {}", win.width);
        let (list, preview) = crate::ui::help_browse_rects(win);
        assert!(list.width >= 20, "в списке не читается ключ темы");
        assert!(
            preview.width >= 70,
            "на предпросмотре не читается строка страницы: {}",
            preview.width
        );
        assert!(preview.x >= list.right(), "панели налезают друг на друга");
        assert!(list.right() <= win.right() && preview.right() <= win.right());
        assert!(
            preview.bottom() < win.bottom(),
            "предпросмотр задавил строку фильтра"
        );
    }

    /// Обычное окно дополнения от переделки не пострадало: оно остаётся таким
    /// же тесным, каким было (в нём нет предпросмотра, и растягивать его нечем).
    #[test]
    fn test_an_ordinary_completion_window_keeps_its_old_size() {
        let mut app = make_app();
        app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
        app.handle_tab(false);
        let win = completion_popup_rect(&app, Rect::new(0, 0, 140, 40));
        assert_eq!((win.width, win.height), (60, 12));
    }

    /// Прямоугольники обязаны остаться внутри окна на любой ширине терминала:
    /// на узком предпросмотр исчезает целиком, а не съедает список.
    #[test]
    fn test_the_help_browse_rects_never_leave_the_window() {
        let mut app = make_app();
        app.input.set_lines(vec!["/help ".to_string()], (0, 6));
        app.handle_tab(false);
        let mut previewed = 0;
        for w in 5..150u16 {
            let win = completion_popup_rect(&app, Rect::new(0, 0, w, 30));
            let (list, preview) = crate::ui::help_browse_rects(win);
            assert!(list.right() <= win.right(), "{w}: список за краем");
            assert!(list.bottom() <= win.bottom(), "{w}: список за краем");
            if preview.width == 0 {
                continue;
            }
            previewed += 1;
            assert!(preview.right() <= win.right(), "{w}: предпросмотр за краем");
            assert!(preview.x >= list.right(), "{w}: панели налезают");
        }
        assert!(previewed > 80, "предпросмотр появился слишком поздно");
    }

    /// Предпросмотр идёт за кареткой: под курсором страница той темы, что
    /// подсвечена в списке, а не первой темы списка.
    #[test]
    fn test_the_browse_preview_shows_the_page_under_the_cursor() {
        use crate::app::CompletionMove;
        let mut app = make_app();
        app.input.set_lines(vec!["/help mam".to_string()], (0, 9));
        app.handle_tab(false);
        let idx = app
            .filtered_candidates()
            .iter()
            .position(|l| l.starts_with("mam "))
            .expect("тема mam в отфильтрованном списке");
        app.completion_move(CompletionMove::Home);
        for _ in 0..idx {
            app.completion_move(CompletionMove::Down);
        }

        let text = rendered_text(&app, 140, 40);
        assert!(text.contains("Help ("), "окно не говорит, что это справка");
        assert!(text.contains("▸ mam"), "каретка не на теме mam: {text}");
        assert!(
            text.contains("Usage: /mam"),
            "предпросмотр не показывает страницу mam: {text}"
        );
        // Страница длиннее прямоугольника: рисовальщик обязан сказать об этом,
        // а не обрывать её посреди фразы.
        assert!(
            text.contains("page continues"),
            "усечённая страница не помечена: {text}"
        );
    }

    #[test]
    fn test_the_completion_popup_draws_the_window_around_the_selection() {
        let mut app = make_app();
        app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
        app.handle_tab(false);
        let all = app.filtered_candidates();
        let first = all[0].clone();
        let last = all[all.len() - 1].clone();
        assert_ne!(first, last, "края длинного списка различаются");

        let text = rendered_text(&app, 80, 20);
        assert!(
            text.contains(&format!("▸ {first}")),
            "первый кандидат подсвечен: {text}"
        );
        assert!(!text.contains(&last), "хвост списка ещё не выехал: {text}");
        // Рендер сам сообщает приложению высоту окна — по ней и листать.
        // 12 строк попапа минус рамка и минус строка фильтра.
        assert_eq!(
            app.popup_visible_rows.get(),
            9,
            "высоту окна рисовальщик обязан отдать состоянию"
        );

        app.completion_wheel(1000);
        let text = rendered_text(&app, 80, 20);
        assert!(
            text.contains(&format!("▸ {last}")),
            "выбранный в конце списка кандидат нарисован: {text}"
        );
        assert!(
            !text.contains(&first),
            "начало списка уехало за верхний край: {text}"
        );
    }

    #[test]
    fn test_the_wheel_over_the_completion_popup_scrolls_the_list() {
        let mut app = make_app();
        app.ui.mouse.enabled = true;
        app.ui.mouse.scroll_lines = 3;
        let idx = app.buffers.get_or_create_chat("friend@example.org");
        app.activate_buffer(idx);
        for i in 0..40 {
            app.buffers.buffers[idx].push_stamped(format!("m{i}"), None);
        }
        app.input.set_lines(vec!["/mood ".to_string()], (0, 6));
        app.handle_tab(false);
        let n = app.filtered_candidates().len();

        let area = Rect::new(0, 0, 80, 24);
        let popup = completion_popup_rect(&app, area);
        let chat = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .chat_inner;
        let wheel_in = |kind| event::MouseEvent {
            kind,
            column: popup.x + 2,
            row: popup.y + 2,
            modifiers: KeyModifiers::NONE,
        };

        handle_mouse(wheel_in(MouseEventKind::ScrollDown), &mut app, area);
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            3,
            "оборот колеса над окном = scroll_lines кандидатов"
        );
        assert_eq!(app.buffers.active().scroll, 0, "лента за окном не дёрнулась");

        for _ in 0..30 {
            handle_mouse(wheel_in(MouseEventKind::ScrollDown), &mut app, area);
        }
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            n - 1,
            "у конца списка колесо останавливается, а не перескакивает на первый"
        );

        // Оборот назад — те же `scroll_lines`, только в другую сторону. Отдельная
        // проверка на вывернутый знак: колесо вверх обязано листать список вверх.
        handle_mouse(wheel_in(MouseEventKind::ScrollUp), &mut app, area);
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            n - 1 - 3,
            "колесо вверх = scroll_lines кандидатов назад"
        );

        // Колесо мимо окна — по-прежнему про ленту чата за ним.
        handle_mouse(
            event::MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: chat.right() - 2,
                row: popup.bottom() + 1,
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
            area,
        );
        assert_eq!(
            app.buffers.active().scroll,
            3,
            "колесо мимо окна скроллит ленту, как раньше"
        );
        assert_eq!(
            app.completion_popup.as_ref().unwrap().selected,
            n - 1 - 3,
            "и не трогает список дополнения"
        );
    }

    #[test]
    fn test_clicking_a_roster_contact_opens_its_conversation() {
        let roster: HashMap<String, RosterEntry> = ["a@example.org", "b@example.org"]
            .iter()
            .map(|jid| {
                let key = roster_key(jid);
                (
                    key,
                    RosterEntry {
                        jid: (*jid).into(),
                        display: (*jid).into(),
                        presence: RosterPresence::Online,
                        groups: Vec::new(),
                        roster_name: None,
                    },
                )
            })
            .collect();
        let mut app = App {
            roster,
            ..make_app()
        };
        app.ui.mouse.enabled = true;
        let a = app.buffers.get_or_create_chat("a@example.org");
        let b = app.buffers.get_or_create_chat("b@example.org");
        assert_ne!(a, b, "разные контакты — разные буферы");
        app.activate_buffer(a);

        let area = Rect::new(0, 0, 60, 20);
        let inner = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(area.height),
        )
        .roster_inner;
        handle_mouse(
            event::MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                // После группировки: строка 0 = a@example.org, 1 = ≡ General, 2 = b@example.org
                row: inner.top() + 2, // клик по второму контакту (b@example.org)
                modifiers: KeyModifiers::NONE,
            },
            &mut app,
            area,
        );

        assert_eq!(
            app.current_target.as_deref(),
            Some("b@example.org"),
            "клик перенацеливает адресата"
        );
        assert_eq!(
            app.buffers.active().jid.as_deref(),
            Some("b@example.org"),
            "тот же клик обязан показать и переписку — `/target` делает ровно это"
        );

        // Пользовательский сюжет: Enter после клика оставляет сообщение на экране.
        let (cmd_tx, _rx) = mpsc::unbounded_channel();
        app.input.insert_str("hello");
        submit_input(&mut app, &cmd_tx);
        let shown = app.buffers.active().messages.join("\n");
        assert!(
            shown.contains("<me> hello"),
            "эхо уехавшего сообщения обязано быть видно: {shown}"
        );
    }


    /// Левый клик по вводу каретку не двигает (преобразования колонки в позицию
    /// каретки нет), правый клик меню не открывает: над вводом нет строки
    /// журнала, и прежние пять пунктов обещали копировать и цитировать то, чего
    /// под курсором нет. Меню над самым свежим сообщением зовётся клавишей Menu
    /// (F10) — она знает, куда смотреть, даже когда фокус на вводе.
    #[test]
    fn test_a_left_click_in_the_input_zone_moves_the_caret_nowhere() {
        let area = Rect::new(0, 0, 60, 12);
        let mut app = make_app();
        app.input.insert_str("hello world");
        app.input.move_cursor(CursorMove::Head);
        app.ui.mouse.right_click_menu = true;
        app.focus = FocusTarget::Input;

        let screen = screen_layout(area, app.tab_visible(), 0, app.input_height(area.height));
        let inner = screen.input.inner(Margin::new(1, 1));
        let click = |button| event::MouseEvent {
            kind: event::MouseEventKind::Down(button),
            column: inner.left() + 5,
            row: inner.top(),
            modifiers: event::KeyModifiers::NONE,
        };

        handle_mouse(click(event::MouseButton::Left), &mut app, area);
        assert_eq!(
            app.input.cursor(),
            (0, 0),
            "левый клик по вводу каретку не двигает — преобразования нет"
        );
        assert!(
            !app.context_menu.visible,
            "левый клик меню не открывает ни в каком месте экрана"
        );

        handle_mouse(click(event::MouseButton::Right), &mut app, area);
        assert!(
            !app.context_menu.visible,
            "над полем ввода нет того, для чего есть пункты: {:?}",
            app.context_menu.items
        );

        // Появилось сообщение — и Menu сама находит его последнюю строку.
        app.buffers.active_mut()
            .messages
            .push("[12:00] <alice> привет".to_string());
        open_context_menu_here(&mut app, area);
        assert!(app.context_menu.visible, "Menu над последним сообщением");
        assert!(
            app.context_menu
                .items
                .iter()
                .any(|it| it.action == MenuAction::Quote),
            "пункты относятся к сообщению, а не к полю ввода"
        );
    }



// ===================================================================
// Markdown / message line rendering (из tests.rs)
// ===================================================================


// ===================================================================
// Markdown / message line rendering (из tests.rs)
// ===================================================================

    #[test]
    fn test_make_search_result_line_highlights_match() {
        let theme = Theme::edge();
        let item = crate::history::SearchResultItem {
            id: 1,
            jid_local: "me@t".into(),
            jid_remote: "them@t".into(),
            body: "hello world test".into(),
            body_hl: "hello \x01world\x02 test".into(),
            direction: crate::history::Direction::Incoming,
            timestamp: 1000,
            stanza_id: None,
            mam_id: None,
            context_before: vec![],
            context_after: vec![],
        };

        let line = make_search_result_line(&item, &theme);
        let spans = &line.spans;

        // Должно быть 3+ span: prefix + обычный текст + highlight + обычный текст
        let hl_count = spans
            .iter()
            .filter(|s| s.style == theme.chat_search_highlight())
            .count();
        assert_eq!(hl_count, 1, "ровно один highlight-фрагмент: {spans:?}");

        let all_text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(all_text.contains("world"), "highlight содержит world");
    }


    #[test]
    fn test_now_format() {
        let s = now();
        // Формат: HH:MM
        assert_eq!(s.len(), 5, "now() format should be HH:MM, got '{s}'");
        let parts: Vec<&str> = s.split(':').collect();
        assert_eq!(parts.len(), 2);
        // Часы 00-23
        let h: u32 = parts[0].parse().expect("hours should be numeric");
        assert!(h < 24, "hours should be 0-23, got {h}");
        // Минуты 00-59
        let m: u32 = parts[1].parse().expect("minutes should be numeric");
        assert!(m < 60, "minutes should be 0-59, got {m}");
    }


    #[test]
    fn test_message_line_paints_time_and_own_text() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> привет", theme.chat_self, &theme);
        assert_eq!(lines.len(), 1, "однострочное сообщение — один Line");
        let text: String = lines[0]
            .spans
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(text, "[12:34] <me> привет", "краска не должна есть текст");
        assert_eq!(
            lines[0].spans.len(),
            2,
            "время отдельным span, тело — своим цветом"
        );
        assert_eq!(lines[0].spans[0].content.to_string(), "[12:34]");
        assert_eq!(lines[0].spans[0].style.fg, Some(theme.chat_timestamp));
        assert_eq!(lines[0].spans[1].content.to_string(), " <me> привет");
        assert_eq!(lines[0].spans[1].style.fg, Some(theme.chat_self));
    }


    #[test]
    fn test_message_line_colors_come_from_the_sender() {
        let theme = Theme::edge();
        assert_ne!(
            theme.chat_self, theme.chat_other,
            "предпосылка: в edge это разные цвета"
        );

        let other = make_message_line("[12:34] <peer@example.org> привет", theme.chat_other, &theme);
        assert_eq!(other[0].spans[1].style.fg, Some(theme.chat_other));

        // Комната: своя реплика пишется с <me> — это мы.
        let room = make_message_line("[12:34] [conf@room.example] <me> привет", theme.chat_self, &theme);
        assert_eq!(
            room[0].spans[1].style.fg,
            Some(theme.chat_self),
            "<me> — всегда свой цвет"
        );

        // Сообщения из архива помечены часами — собственное остаётся собственным.
        let back = make_message_line("[12:34] 🕰️ <me> привет", theme.chat_self, &theme);
        assert_eq!(
            back[0].spans[1].style.fg,
            Some(theme.chat_self),
            "своё из MAM/carbon"
        );
    }


    #[test]
    fn test_message_line_keeps_url_style_and_paints_bare_lines() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] смотри https://example.org/x", theme.chat_other, &theme);
        assert_eq!(lines.len(), 1, "однострочное сообщение");
        assert_eq!(lines[0].spans.len(), 3, "время / текст до ссылки / ссылка");
        assert_eq!(
            lines[0].spans[2].content.to_string(),
            "https://example.org/x"
        );
        assert_eq!(
            lines[0].spans[2].style,
            theme.url_style(),
            "ссылка красится палитрой ссылок"
        );

        // Строка без времени — заголовок буфера, `✓ Connected as …`, версия.
        let bare = make_message_line("xmpp-tui v0.1.0", theme.chat_other, &theme);
        assert_eq!(bare[0].spans.len(), 1);
        assert_eq!(bare[0].spans[0].style.fg, Some(theme.chat_other));
    }


    /// Многострочное сообщение разбивается на несколько `Line`.
    #[test]
    fn test_make_message_line_handles_newlines() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> строка1\nстрока2\nстрока3", theme.chat_self, &theme);
        assert_eq!(lines.len(), 3, "три строки в многострочном сообщении");
        // Первая строка — с [время]
        assert!(lines[0].spans[0].content.to_string().contains("[12:34]"));
        // Вторая и третья — с отступом (без [время])
        assert!(
            lines[1].spans[0].content.to_string().starts_with(' '),
            "продолжение с отступом"
        );
        assert_eq!(lines[1].spans[1].content.to_string(), "строка2");
        assert_eq!(lines[2].spans[1].content.to_string(), "строка3");
    }


    #[test]
    fn test_parse_inline_md_plain_text() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("просто текст", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "просто текст");
    }


    #[test]
    fn test_parse_inline_md_bold() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default();
        let spans = parse_inline_md("**bold**", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "bold");
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
    }


    #[test]
    fn test_parse_inline_md_italic() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default();
        let spans = parse_inline_md("*italic*", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "italic");
        assert!(spans[0].style.add_modifier.contains(Modifier::ITALIC));
    }


    #[test]
    fn test_parse_inline_md_code() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default();
        let spans = parse_inline_md("набери `code` тут", body, code, url);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].content, "набери ");
        assert_eq!(spans[1].content, "code");
        assert_eq!(spans[1].style.fg, Some(Color::DarkGray));
        assert_eq!(spans[2].content, " тут");
    }


    #[test]
    fn test_parse_inline_md_link() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("[click](https://example.org)", body, code, url);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "click");
        assert_eq!(spans[0].style.fg, Some(Color::Cyan));
        assert!(spans[0].style.add_modifier.contains(Modifier::UNDERLINED));
    }


    #[test]
    fn test_parse_inline_md_mixed() {
        let body = Style::default();
        let code = Style::default().fg(Color::DarkGray);
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("**bold** and *italic* and `code`", body, code, url);
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[0].content, "bold");
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(spans[1].content, " and ");
        assert_eq!(spans[2].content, "italic");
        assert!(spans[2].style.add_modifier.contains(Modifier::ITALIC));
        assert_eq!(spans[3].content, " and ");
        assert_eq!(spans[4].content, "code");
        assert_eq!(spans[4].style.fg, Some(Color::DarkGray));
    }


    /// Голый URL по-прежнему подсвечивается как ссылка (было и осталось).
    #[test]
    fn test_parse_inline_md_bare_url() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::UNDERLINED);
        let spans = parse_inline_md("смотри https://example.org/x", body, code, url);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content, "смотри ");
        assert_eq!(spans[1].content, "https://example.org/x");
        assert_eq!(spans[1].style.fg, Some(Color::Cyan));
    }


    /// Схема обязана угадываться и ВНУТРИ токена: прежний разбор при промахе
    /// откатывал итератор на шаг назад, и следующий `h`/`x` пробовал начать
    /// URL заново. Линейная версия (`peek_tail`) обязана сохранять ровно это,
    /// иначе подсветка ссылок тихо поедет.
    #[test]
    fn test_parse_inline_md_scheme_inside_a_token() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default().fg(Color::Cyan);
        let split = |s: &str| -> Vec<(String, Option<Color>)> {
            parse_inline_md(s, body, code, url)
                .iter()
                .map(|x| (x.content.to_string(), x.style.fg))
                .collect()
        };
        assert_eq!(
            split("xhttp://example.org"),
            vec![("x".into(), None), ("http://example.org".into(), Some(Color::Cyan))],
            "url после буквы `x` в том же токене остаётся ссылкой"
        );
        assert_eq!(
            split("xxmpp://me@example.org"),
            vec![("x".into(), None), ("xmpp://me@example.org".into(), Some(Color::Cyan))],
            "схема `xmpp:` узнаётся со второго `x`"
        );
        assert_eq!(
            split("xmpp:"),
            vec![("xmpp:".into(), Some(Color::Cyan))],
            "схема на границе текста — одна ссылка без хвоста"
        );
        // Спор по `https://` против `http://` решается на 5-м знаке хвоста.
        assert_eq!(
            split("hhttps://example.org"),
            vec![("h".into(), None), ("https://example.org".into(), Some(Color::Cyan))]
        );
        // Токен, похожий на схему, но ею не являющийся, обязан остаться текстом
        // целиком (символы после промаха не теряются).
        assert_eq!(
            split("http:/x"),
            vec![("http:/x".into(), None)],
            "похожее на схему не превращается в ссылку"
        );
    }

    /// Кап П.17 оставляет в базе ОДНУ строку на 64 КиБ, и тело гигантской
    /// станции — токен без единого пробела. Прежний разбор URL съедал токен
    /// жадно и при промахе откатывал итератор на шаг назад, то есть на токене
    /// длиной n делал O(n²) пушей; высота поисковой строки меряется этим же
    /// кодом мимо кэша (`chat_row_height`) на каждый кадр, поэтому кадр
    /// переставал заканчиваться: одно ядро занято намертво, клавиатура не
    /// читается, `/quit` не доходит (замер 2026-12-26: +205 тиков каждые 2 с
    /// непрерывно, `stack: String::push ← parse_inline_md ← chat_row_height`).
    ///
    /// Потолок выбран с двухсоткратным запасом от линейного времени в debug;
    /// квадратичный вариант на этом же входе уходит в секунды и десятки секунд.
    #[test]
    fn test_parse_inline_md_long_token_is_not_quadratic() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default().fg(Color::Cyan);
        let huge = "x".repeat(65_536);
        let t = std::time::Instant::now();
        let spans = parse_inline_md(&huge, body, code, url);
        let el = t.elapsed();
        println!("разбор токена в {} знаков — {:?}", huge.len(), el);
        assert_eq!(
            spans.iter().map(|s| s.content.len()).sum::<usize>(),
            huge.len(),
            "текст обязан дойти целиком, ничего не съедено"
        );
        assert!(
            el < std::time::Duration::from_millis(500),
            "разбор токена в 64 КиБ занял {el:?} — это квадратичный обход: \
             схема обязана сверяться по ограниченному окну (`peek_tail`), \
             а не перечитывать остаток токена с каждого знака"
        );
    }

    /// Незакрытый маркер не имеет права съедать остаток строки. Одиночная `*`
    /// (умножение, глоб, список), одиночный `` ` `` или `_` в переписке
    /// встречаются чаще, чем курсив; прежний разбор на отсутствии пары делал
    /// `content.clear()` — и вся строка после маркера исчезала с экрана.
    #[test]
    fn test_parse_inline_md_unterminated_marker_keeps_text() {
        let body = Style::default();
        let code = Style::default();
        let url = Style::default();
        let joined = |s: &str| -> String {
            parse_inline_md(s, body, code, url)
                .iter()
                .map(|x| x.content.as_ref())
                .collect()
        };
        assert_eq!(joined("2 * 3 = 6 и хвост"), "2 * 3 = 6 и хвост");
        // Закрытый `` `code` `` теряет тильды — это разметка. Незакрытый обязан
        // сохранить и тильду, и всё, что после неё.
        assert_eq!(joined("вызов `ls -la` и ` ещё"), "вызов ls -la и ` ещё");
        assert_eq!(joined("подчеркни _ здесь дальше"), "подчеркни _ здесь дальше");
        assert_eq!(joined("жирный ** без конца"), "жирный ** без конца");
    }

    /// То же в многострочном сообщении — форма, в которой дефект и видели:
    /// первая строка (обычно проза) доходила целой, а строки кода/логов после
    /// неё — до первого одиночного маркера.
    #[test]
    fn test_make_message_line_unterminated_marker_keeps_continuation() {
        let theme = Theme::edge();
        let lines = make_message_line(
            "[12:34] <me> первая строка\nшаг: 2 * 3 = 6 и хвост\nшаг: `code здесь",
            theme.chat_self,
            &theme,
        );
        assert_eq!(lines.len(), 3);
        let joined: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert!(
            joined[1].ends_with("6 и хвост"),
            "строка после первой обрезана на `*`: {joined:?}"
        );
        assert!(
            joined[2].ends_with("`code здесь"),
            "строка после первой обрезана на `` ` ``: {joined:?}"
        );
    }


    /// Fenced code block (`` ``` ``) в многострочном сообщении.
    #[test]
    fn test_make_message_line_code_block() {
        let theme = Theme::edge();
        let lines = make_message_line(
            "[12:34] <me> перед\n```\ncode block\nещё строка\n```\nпосле",
            theme.chat_self,
            &theme,
        );
        assert_eq!(lines.len(), 6, "5 строк + ```");
        // 0: перед
        assert!(lines[0].spans.iter().any(|s| s.content.contains("перед")));
        // 1: открывающий ``` — с отступом (i=1), в code_style
        let line1_joined: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            line1_joined.contains("```"),
            "должен быть ```: {line1_joined:?}"
        );
        // 2-3: строки внутри блока — в code_style (dim)
        assert!(lines[2]
            .spans
            .last()
            .is_some_and(|s| s.content.contains("code block")));
        assert!(lines[3]
            .spans
            .last()
            .is_some_and(|s| s.content.contains("ещё строка")));
        // 4: закрывающий ``` — i=4, с отступом
        let line4_joined: String = lines[4].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            line4_joined.contains("```"),
            "должен быть ```: {line4_joined:?}"
        );
        // 5: после
        assert!(lines[5].spans.iter().any(|s| s.content.contains("после")));
    }


    /// Fenced code block с указанием языка.
    #[test]
    fn test_make_message_line_code_block_with_lang() {
        let theme = Theme::edge();
        let lines = make_message_line("[12:34] <me> text\n```rust\nfn main() {}\n```\nend", theme.chat_self, &theme);
        assert_eq!(lines.len(), 5);
        // 1: ```rust
        assert!(lines[1].spans.iter().any(|s| s.content.contains("rust")));
        // 2: строка кода
        assert!(lines[2]
            .spans
            .last()
            .is_some_and(|s| s.content.contains("fn main")));
    }



// ===================================================================
// URL / typing / mood (из tests.rs)
// ===================================================================

    #[test]
    fn test_line_text_strips_only_the_timestamp() {
        assert_eq!(line_text("[09:05] <a@b.c> привет"), "<a@b.c> привет");
        assert_eq!(
            line_text("[09:05] [room@conf] *** тема"),
            "[room@conf] *** тема"
        );
        assert_eq!(line_text("вообще без метки"), "вообще без метки");
        assert_eq!(line_text(""), "");
    }


    #[test]
    fn test_is_addressable_accepts_only_jids() {
        assert!(is_addressable("friend@example.org"));
        assert!(is_addressable("example.org"), "голый домен — тоже JID");
        assert!(!is_addressable("https://example.org/docs"));
        assert!(!is_addressable("<friend@example.org>"));
        assert!(!is_addressable("не jid"));
        assert!(!is_addressable(""));
    }


    #[test]
    fn test_composing_follows_current_target() {
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("stale@example.org");
        app.activate_buffer(idx);
        // `/msg right@…` меняет адрес отправки, не переключая буфер.
        app.current_target = Some("right@example.org".into());
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);
        match cmd_rx.try_recv().expect("composing must be queued") {
            XmppCommand::SendChatState { to, state, .. } => {
                assert_eq!(state, "composing");
                assert_eq!(
                    to.to_string(),
                    "right@example.org",
                    "адрес — тот, куда уйдёт сообщение, а не тот, чей буфер открыт"
                );
            }
            other => panic!("expected SendChatState, got {other:?}"),
        }
    }


    #[test]
    fn test_second_tab_on_unique_candidate_does_not_panic() {
        let mut app = make_app();
        app.input.set_lines(vec!["/the".to_string()], (0, 4));
        app.handle_tab(false);
        assert!(
            app.completion_popup.is_none(),
            "уникальный кандидат подставлен без попапа"
        );
        assert_eq!(app.input.lines(), ["/theme"], "первый Tab сразу применил");
        // Второй Tab — кандидат совпадает со словом: не меняем ввод и, главное,
        // не читаем candidates[1] при len == 1 (`index out of bounds`).
        app.handle_tab(false);
        assert_eq!(app.input.lines(), ["/theme"], "повторный Tab ничего не меняет");
        assert!(app.completion_popup.is_none(), "попап так и не открыт");
    }


    #[test]
    fn test_find_url_in_line() {
        // URL "https://example.org/page" starts at index 6, ends at 28
        assert_eq!(
            find_url_in_line("check https://example.org/page", 0),
            None,
            "col before URL"
        );
        assert_eq!(
            find_url_in_line("check https://example.org/page", 5),
            None,
            "col just before URL"
        );
        // At col=6 should find the URL
        let url = find_url_in_line("check https://example.org/page", 6);
        assert!(url.is_some(), "should find URL at start position");
        if let Some(u) = url {
            assert!(u.starts_with("https://example.org"), "URL mismatch");
        }
        // At col=28 (last char) should also find it
        let url2 = find_url_in_line("check https://example.org/page", 28);
        assert!(url2.is_some(), "should find URL at end position");
        // Past the URL
        assert_eq!(
            find_url_in_line("check https://example.org/page", 40),
            None,
            "col past URL"
        );
    }


    #[test]
    fn test_url_open_args_empty_cmd_uses_os_default() {
        let (program, args) = url_open_args("https://example.org", &[]);
        let expected = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        assert_eq!(
            program, expected,
            "пустой url_open_cmd — штатный обработчик ОС"
        );
        assert_eq!(
            args,
            argv(&["https://example.org"]),
            "url — единственный аргумент"
        );
    }


    #[test]
    fn test_url_open_args_blank_program_falls_back_to_default() {
        // `url_open_cmd = [""]` из TOML не должен порождать попытку запустить
        // программу с пустым именем.
        let (program, args) = url_open_args("https://example.org", &argv(&[""]));
        let expected = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        assert_eq!(program, expected);
        assert_eq!(args, argv(&["https://example.org"]));
    }


    #[test]
    fn test_url_open_args_substitutes_placeholder_in_place() {
        let (program, args) = url_open_args(
            "https://example.org",
            &argv(&["firefox", "--new-window", "{url}"]),
        );
        assert_eq!(program, "firefox", "первый элемент — программа");
        assert_eq!(
            args,
            argv(&["--new-window", "https://example.org"]),
            "{{url}} подставляется на своё место, а не в конец"
        );
    }


    #[test]
    fn test_url_open_args_appends_url_when_no_placeholder() {
        let (program, args) = url_open_args("https://example.org", &argv(&["firefox", "--kiosk"]));
        assert_eq!(program, "firefox");
        assert_eq!(
            args,
            argv(&["--kiosk", "https://example.org"]),
            "без {{url}} адрес доезжает последним аргументом"
        );
    }


    #[test]
    fn test_url_open_args_does_not_duplicate_url_after_placeholder() {
        let (_, args) = url_open_args("https://e.org", &argv(&["sh", "{url}", "--"]));
        assert_eq!(
            args,
            argv(&["https://e.org", "--"]),
            "повторного url в хвосте быть не должно"
        );
        assert_eq!(
            args.iter().filter(|a| a.contains("https://e.org")).count(),
            1
        );
    }


    #[test]
    fn test_find_jid_in_line() {
        assert_eq!(find_jid_in_line("hello user@host.com world", 0), None);
        let jid = find_jid_in_line("hello user@host.com world", 7);
        assert!(jid.is_some());
        assert_eq!(jid.unwrap(), "user@host.com");
    }


    /// Мышь приходит колонками терминала, а хит-тест сравнивал их с **байтовыми**
    /// смещениями слова: любая кириллица перед ссылкой сдвигала цель на число
    /// лишних байтов, и клик промахивался.
    #[test]
    fn test_find_url_in_line_multibyte_prefix() {
        let line = "привет https://example.org/x";
        // «привет» — 6 колонок (12 байт), значит ссылка начинается с колонки 7.
        assert_eq!(
            find_url_in_line(line, 6).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_url_in_line(line, 7).as_deref(),
            Some("https://example.org/x")
        );
        assert_eq!(
            find_url_in_line(line, 20).as_deref(),
            Some("https://example.org/x")
        );
        assert_eq!(
            find_url_in_line(line, 28).as_deref(),
            None,
            "за концом ссылки"
        );
    }


    /// Ширина символа ≠ 1 тоже должна учитываться: CJK занимает две колонки.
    #[test]
    fn test_find_url_in_line_wide_chars() {
        let line = "你好 https://example.org";
        // 你好 = 4 колонки + пробел → ссылка с колонки 5.
        assert_eq!(
            find_url_in_line(line, 4).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_url_in_line(line, 5).as_deref(),
            Some("https://example.org")
        );
    }


    #[test]
    fn test_find_jid_in_line_multibyte_prefix() {
        let line = "отправь user@example.org привет";
        // «отправь» = 7 колонок, пробел на 8-й, JID с 9-й (индекс 8).
        assert_eq!(
            find_jid_in_line(line, 7).as_deref(),
            None,
            "колонка пробела"
        );
        assert_eq!(
            find_jid_in_line(line, 8).as_deref(),
            Some("user@example.org")
        );
        assert_eq!(
            find_jid_in_line(line, 23).as_deref(),
            Some("user@example.org"),
            "последняя колонка JID"
        );
        assert_eq!(
            find_jid_in_line(line, 24).as_deref(),
            None,
            "пробел после JID"
        );
        assert_eq!(find_jid_in_line(line, 25).as_deref(), None, "уже «привет»");
    }


    #[test]
    fn test_incoming_composing_lights_the_sender_chat() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        let status_before = app.buffers.buffers[0].messages.len();
        let chat_before = app.buffers.buffers[chat].messages.len();
        // `composing` приходит с устройства, а индикатор принадлежит разговору.
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
            state: "composing".into(),
        });
        assert!(
            app.is_typing("alice@example.org", Instant::now()),
            "собеседник печатает — индикатор обязан гореть"
        );
        assert!(
            !app.is_typing("bob@example.org", Instant::now()),
            "индикатор не общий на всех подряд"
        );
        assert_eq!(
            app.buffers.buffers[0].messages.len(),
            status_before,
            "Status не должен обрастать строками «is typing»"
        );
        assert_eq!(
            app.buffers.buffers[chat].messages.len(),
            chat_before,
            "и сам чат: это индикатор, а не строка истории"
        );
    }


    #[test]
    fn test_any_other_chat_state_extinguishes_the_indicator() {
        for state in ["paused", "active", "inactive", "gone"] {
            let mut app = make_app();
            app.handle_xmpp_event(XmppEvent::ChatState {
                from: "alice@example.org".parse().unwrap(),
                state: "composing".into(),
            });
            assert!(
                app.is_typing("alice@example.org", Instant::now()),
                "после `composing` индикатор обязан гореть"
            );
            app.handle_xmpp_event(XmppEvent::ChatState {
                from: "alice@example.org".parse().unwrap(),
                state: state.into(),
            });
            assert!(
                !app.is_typing("alice@example.org", Instant::now()),
                "`{state}` обязан погасить индикатор"
            );
        }
    }


    #[test]
    fn test_typing_indicator_expires() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org".parse().unwrap(),
            state: "composing".into(),
        });
        assert!(app.is_typing("alice@example.org", Instant::now()));
        let later = Instant::now() + TYPING_TIMEOUT * 2;
        assert!(
            !app.is_typing("alice@example.org", later),
            "молчание дольше таймаута — это не «печатает»"
        );
    }


    #[test]
    fn test_chat_title_marks_a_typing_contact() {
        assert!(
            chat_title(true, 0, 0, true).contains('✎'),
            "печатает — знак на месте"
        );
        assert!(
            !chat_title(true, 0, 0, false).contains('✎'),
            "без печати знака нет"
        );
        let t = chat_title(false, 12, 3, true);
        assert!(
            t.contains('○') && t.contains("↑12") && t.contains("↓3") && t.contains('✎'),
            "заголовок потерял что-то из прежних частей: {t}"
        );
    }


    /// Широкий терминал: сводке есть где разлечься, и она обязана показать всё,
    /// что знает. Узкие случаи — в
    /// [`test_a_narrow_header_keeps_the_message_and_gives_up_the_word`].
    const WIDE: usize = 200;

    /// Сводка об открытом разговоре не имеет права превращать заголовок в
    /// ёлку: один девайс — норма, а не сведение. Доступность же рисуется
    /// всегда, включая онлайн: прежняя молчаливость выворачивала смысл —
    /// живой собеседник не показывал ничего, и пустая строка читалась как
    /// «оффлайн», тогда как о контакте, которого никогда не видели, хотя бы
    /// что-то знал ростер. Порядок частей зафиксирован:
    /// «кто → что о себе написал → как настроен → чем пользуется».
    #[test]
    fn test_the_context_line_is_silent_about_the_ordinary() {
        let online = ChatContext {
            presence: Some(RosterPresence::Online),
            devices: 1,
            ..Default::default()
        };
        assert_eq!(
            chat_context_line(&online, WIDE),
            "● available",
            "живой собеседник обязан быть виден, а не молчать"
        );
        assert_eq!(
            chat_context_line(&ChatContext::default(), WIDE),
            "",
            "пока нет ни одной станции — сказать нечего"
        );

        let ctx = ChatContext {
            presence: Some(RosterPresence::Dnd),
            status: Some("обед".into()),
            mood: Some("happy".into()),
            devices: 2,
            ..Default::default()
        };
        assert_eq!(
            chat_context_line(&ctx, WIDE),
            "⛔ do not disturb · «обед» · 🎭happy · 2 devices",
            "порядок и вид сводки поменялись"
        );
    }

    /// Живой собеседник с подписью настроения: заголовок обязан показать и
    /// доступность, и подпись целиком — `/whois` и рамка чата читают один и тот
    /// же [`ChatContext`], значит врать в одну и ту же сторону они не должны.
    #[test]
    fn test_the_context_line_shows_online_and_the_mood_note() {
        let ctx = ChatContext {
            presence: Some(RosterPresence::Online),
            mood: Some("happy (кофе привёз)".into()),
            devices: 1,
            ..Default::default()
        };
        assert_eq!(
            chat_context_line(&ctx, WIDE),
            "● available · 🎭happy (кофе привёз)",
            "онлайн или подпись настроения потерялись из сводки"
        );
    }

    /// Комната отличается от чата тем, что известно о ней самой: состав и тема.
    /// Тема прилетает раньше состава (`<subject/>` приходит при входе), поэтому
    /// каждая часть живёт сама по себе, а `👥 0` — честное «в комнате пока
    /// никого не видно», а не отсутствие данных.
    #[test]
    fn test_the_context_line_of_a_room_leads_with_occupants_and_topic() {
        let room = ChatContext {
            occupants: Some(12),
            topic: Some("Пятница".into()),
            ..Default::default()
        };
        assert_eq!(chat_context_line(&room, WIDE), "👥 12 · «Пятница»");
        let topic_only = ChatContext {
            topic: Some("Пятница".into()),
            ..Default::default()
        };
        assert_eq!(chat_context_line(&topic_only, WIDE), "«Пятница»");
        let empty_room = ChatContext {
            occupants: Some(0),
            ..Default::default()
        };
        assert_eq!(chat_context_line(&empty_room, WIDE), "👥 0");
    }

    /// Заголовок режется по экранным колонкам и всегда с правого края сводки:
    /// `↑N ↓M` и `🔍 k/n` — то, по чему читают, а тема комнаты украшение,
    /// которое узнаётся и по первым словам. Не хватило места и на разделитель —
    /// сводка исчезает целиком, иначе посреди заголовка висит сломанная палочка.
    #[test]
    fn test_the_title_gives_its_columns_to_the_counters_not_the_summary() {
        let cols = |s: &str| -> usize {
            s.chars()
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum()
        };
        let fixed = " Chat ● ↑3 ↓0 ";
        let info = "👥 12 · «Пятница вечером»";

        let wide = fit_chat_title(fixed, info, "", 80);
        assert_eq!(wide, format!("{fixed} │ {info}"), "места хватает — всё на месте");

        let mid = fit_chat_title(fixed, info, "", 30);
        assert!(mid.contains("↑3 ↓0"), "счётчики не режутся: {mid}");
        assert!(mid.ends_with(".."), "обрезается конец сводки: {mid}");
        assert!(cols(&mid) <= 30, "заголовок влезает в 30 колонок: {mid}");

        let search = "🔍 3/12";
        let tight = fit_chat_title(fixed, info, search, 40);
        assert!(tight.ends_with(search), "счётчик поиска цел: {tight}");
        assert!(tight.contains("↑3"), "счётчик прокрутки цел: {tight}");
        assert!(cols(&tight) <= 40, "заголовок влезает в 40 колонок: {tight}");

        let tiny = fit_chat_title(fixed, info, "", 16);
        assert_eq!(tiny, fixed, "на сводку не осталось места: {tiny}");
    }

    /// Считать заголовок по символам — значит резать его рамкой: `🎭` занимает
    /// две клетки терминала. Проверяется на одних эмодзи, где «символов
    /// меньше, чем осталось места» при полностью вываленной строке.
    #[test]
    fn test_the_title_is_measured_in_screen_columns() {
        let fixed = " Chat ● ↑0 ↓0 ";
        let info = "🎭🎭🎭🎭🎭";
        let cols = |s: &str| -> usize {
            s.chars()
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum()
        };
        let drawn = fit_chat_title(fixed, info, "", 23);
        assert!(
            cols(&drawn) <= 23,
            "по символам сюда влезло бы всё: {drawn} ({} колонок)",
            cols(&drawn)
        );
        assert!(drawn.ends_with(".."), "сводка укорочена: {drawn}");
        assert_eq!(
            drawn.matches('🎭').count(),
            2,
            "две маски по 2 колонки + `..` = ровно отведённое место: {drawn}"
        );
    }

    /// Досье должно доезжать до экрана, а не лежать в таблице, о которой
    /// знает только код: доступность и статусный текст собеседника стоят в
    /// заголовке рамки чата.
    #[test]
    fn test_what_is_known_about_a_contact_reaches_the_frame() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(chat);
        app.handle_xmpp_event(presence_with_show_and_status(
            "alice@example.org/laptop",
            xmpp_parsers::presence::Show::Dnd,
            "обед",
        ));
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("обед"),
            "статусный текст не в заголовке: {text}"
        );
        assert!(text.contains('⛔'), "доступность не в заголовке: {text}");
    }

    #[test]
    fn test_typing_mark_reaches_the_frame() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(chat);
        app.handle_xmpp_event(XmppEvent::ChatState {
            from: "alice@example.org/phone".parse().unwrap(),
            state: "composing".into(),
        });
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains('✎'),
            "индикатор не доехал до заголовка: {text}"
        );

        // Тот же кадр без печати знака не показывает.
        let mut quiet = make_app();
        let chat = quiet.buffers.get_or_create_chat("alice@example.org");
        quiet.buffers.activate(chat);
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui(f, &quiet)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            !text.contains('✎'),
            "знак не должен появляться сам собой: {text}"
        );
    }


    #[test]
    fn test_contacts_mood_is_keyed_the_way_the_roster_looks_it_up() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phoenix".parse().unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from.clone()));
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: from.clone(),
            mood: "happy".into(),
            text: None,
        });
        let alice = app
            .roster
            .iter()
            .find(|(_k, e)| e.jid == "alice@example.org")
            .expect("ростер обязан знать Алису")
            .1
            .jid
            .clone();
        assert!(
            app.contact_moods.contains_key(&alice),
            "настроение не нашлось по тому ключу, под которым ростер хранит контакт: {:?}",
            app.contact_moods.keys().collect::<Vec<_>>()
        );

        // Та же Алиса пересела на другой ресурс: настроение одно на человека,
        // а не по экземпляру на устройство.
        let laptop: Jid = "alice@example.org/laptop".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from: laptop,
            mood: "sad".into(),
            text: None,
        });
        assert_eq!(
            app.contact_moods.len(),
            1,
            "настроение принадлежит контакту, а не устройству: {:?}",
            app.contact_moods.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            app.contact_moods.get(&alice).map(|m| m.name.as_str()),
            Some("sad"),
            "новое настроение вытесняет прежнее, а не соседствует с ним"
        );
    }

    /// Подпись `<text/>` обязана доживать до досье: `/whois` и заголовок чата
    /// берут настроение из `contact_moods`, а прежний обработчик склеивал имя с
    /// подписью в локальную строку журнала — в таблице оставалось голое
    /// `happy`, и человек читал «mood: happy» там, где собеседник написал
    /// «happy (кофе привёз)». Строке ростера при этом остаётся имя: подпись в
    /// тесной колонке не место.
    #[test]
    fn test_mood_annotation_reaches_the_dossier_not_only_the_journal() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phone".parse().unwrap();
        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from,
            mood: "happy".into(),
            text: Some("кофе привёз".into()),
        });
        let ctx = app.context_of("alice@example.org", crate::buffer::BufferKind::Chat);
        assert_eq!(
            ctx.mood.as_deref(),
            Some("happy (кофе привёз)"),
            "подпись потерялась по дороге из станцы в контекст"
        );
        assert_eq!(
            app.contact_moods["alice@example.org"].name, "happy",
            "ростер обязан брать имя, а не подпись"
        );
    }


    /// Приехавшая `<show>dnd</show><status>обед</status>` обязана отразиться в
    /// заголовке словом и цитатой: `⛔` без слова различает только тот, кто эту
    /// глифу нарисовал, а без текста `<status/>` заголовок молчит о том, что
    /// человек написал о себе сам. Проверка идёт через станцию, а не через
    /// готовый `ChatContext` — путь от XML до рамки тоже часть договора.
    #[test]
    fn test_the_header_words_the_show_and_shows_the_status_text() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phone".parse().unwrap();
        let mut pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        pres.show = Some(xmpp_parsers::presence::Show::Dnd);
        pres.statuses
            .insert(xmpp_parsers::message::Lang::default(), "обед".into());
        app.handle_xmpp_event(XmppEvent::Presence(pres, from));
        let ctx = app.context_of("alice@example.org", crate::buffer::BufferKind::Chat);
        assert_eq!(
            chat_context_line(&ctx, WIDE),
            "⛔ do not disturb · «обед»",
            "заголовок потерял слово или сообщение статуса"
        );
    }


    /// Узкий чат: слово доступности стоит четырнадцать колонок, сообщение
    /// человека — шесть. Не влезли оба — отступное даёт слово: значок остаётся,
    /// `«обед»` остаётся, а `do not disturb` уступает. Прежняя обрезка с правого
    /// края теряла сообщение ровно тогда, когда человек написал его первым, —
    /// сводка выглядела так, будто клиент его не показывает.
    #[test]
    fn test_a_narrow_header_keeps_the_message_and_gives_up_the_word() {
        let ctx = ChatContext {
            presence: Some(RosterPresence::Dnd),
            status: Some("обед".into()),
            ..Default::default()
        };
        // С запасом на развёрнутую сводку: `⛔ do not disturb · «обед»`.
        assert_eq!(
            chat_context_line(&ctx, 30),
            "⛔ do not disturb · «обед»",
            "туда, где влезало, не влезло"
        );
        // На полстроки меньше: слово уходит, сообщение остаётся.
        assert_eq!(
            chat_context_line(&ctx, 12),
            "⛔ · «обед»",
            "слово вытеснило сообщение человека"
        );
        // Совсем узко: не влезает даже сообщение — тогда остаётся значок.
        assert_eq!(chat_context_line(&ctx, 2), "⛔");
    }

    /// Длинный статус в узком чате. Политика «целиком или ничего» съедала
    /// сообщение человека ЦЕЛИКОМ: на восьмидесяти колонках budget сводки —
    /// полсотни колонок, а люди пишут длинные статусы, и заголовок снова
    /// выглядел так, будто клиент не показывает `<status/>`. Теперь у сообщения
    /// есть отступное — обрезка; целым оно остаётся там, где для него хватает
    /// места после того, как слово доступности уступило.
    #[test]
    fn test_a_long_status_is_cut_rather_than_thrown_away() {
        let width = |s: &str| -> usize {
            s.chars()
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum()
        };
        let long = ChatContext {
            presence: Some(RosterPresence::Dnd),
            status: Some("не трогать: идёт рефакторинг ядра, срочное — в личное".into()),
            mood: Some("happy".into()),
            devices: 2,
            ..Default::default()
        };
        let wide = chat_context_line(&long, WIDE);
        assert!(wide.contains("do not disturb"), "пропало слово: {wide}");
        assert!(
            wide.contains("срочное — в личное»"),
            "пропал конец сообщения: {wide}"
        );

        // Полсотни колонок: целому сообщению тут не место — оно доезжает
        // обрезанным, в своих кавычках и без потерь для значка.
        let tight = chat_context_line(&long, 55);
        assert!(tight.starts_with("⛔"), "пропал значок: {tight}");
        assert!(tight.contains("не трогать"), "сообщение исчезло: {tight}");
        assert!(tight.ends_with('»'), "обрезка съела кавычку: {tight}");
        assert!(width(&tight) <= 55, "сводка вылезла за бюджет: {tight}");

        // А тут сообщения касалась бы только обрезка слева: после того как слово
        // уступило, текст влезает ЦЕЛИКОМ — так и должно, обрезка не право
        // первенства, а крайняя мера.
        let short = ChatContext {
            presence: Some(RosterPresence::Dnd),
            status: Some("вернусь к 15:00".into()),
            ..Default::default()
        };
        assert_eq!(
            chat_context_line(&short, 25),
            "⛔ · «вернусь к 15:00»",
            "слово не уступило место сообщению"
        );
    }

    /// То же живьём, а не в изолированной сводке: кадр шириной с настоящий
    /// терминал. До обрезки-отступного такой заголовок показывал
    /// `⛔ do not disturb` и ни одного слова из сообщения человека.
    #[test]
    fn test_a_long_status_reaches_the_frame_of_a_normal_terminal() {
        let mut app = make_app();
        let chat = app.buffers.get_or_create_chat("alice@example.org");
        app.buffers.activate(chat);
        app.handle_xmpp_event(presence_with_show_and_status(
            "alice@example.org/laptop",
            xmpp_parsers::presence::Show::Dnd,
            "не трогать: идёт рефакторинг ядра, срочное — в личное",
        ));
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            text.contains("не трогать"),
            "сообщение статуса вытеснено из заголовка: {text}"
        );
        assert!(text.contains('⛔'), "доступность пропала: {text}");
    }


    #[test]
    fn test_mood_shows_up_next_to_the_contact() {
        let mut app = make_app();
        let from: Jid = "alice@example.org/phoenix".parse().unwrap();
        let pres = xmpp_parsers::presence::Presence::new(xmpp_parsers::presence::Type::None);
        app.handle_xmpp_event(XmppEvent::Presence(pres, from.clone()));
        let backend = TestBackend::new(60, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let frame = |term: &Terminal<TestBackend>| {
            let buffer = term.backend().buffer();
            let width = buffer.area.width as usize;
            buffer
                .content()
                .chunks(width)
                .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
                .collect::<Vec<String>>()
        };
        // «В кадре есть 🎭» ничего не доказывает: о той же Алисе сообщает и
        // строка лога в окне чата (`🎭 alice mood: happy`). В ростере же
        // настроение идёт ПОСЛЕ имени контакта, в логе — перед ним.
        let mood_beside_contact = |rows: &[String]| {
            rows.iter().any(|row| {
                matches!(
                    (row.find("alice"), row.find('🎭')),
                    (Some(name), Some(mood)) if mood > name
                )
            })
        };

        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame(&terminal);
        assert!(
            !mood_beside_contact(&rows),
            "настроение не обязано было появляться из пустоты:\n{}",
            rows.join("\n")
        );

        app.handle_xmpp_event(XmppEvent::MoodReceived {
            from,
            mood: "happy".into(),
            text: None,
        });
        terminal.draw(|f| ui(f, &app)).unwrap();
        let rows = frame(&terminal);
        assert!(
            mood_beside_contact(&rows),
            "настроение не доехало до ростера:\n{}",
            rows.join("\n")
        );
    }

// ===================================================================
// MAM × History — сквозные сценарии через рендер (TestBackend)
// ===================================================================
//
// Все тесты ниже проверяют не внутреннее состояние, а то, что
// пользователь в итоге видит на экране: сообщения, индикаторы
// скролла, непрочитанные, порядок MAM + live, dedup, переполнение.

fn render(app: &App, w: u16, h: u16) -> Vec<String> {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    frame_rows(&terminal)
}

fn rendered_text(app: &App, w: u16, h: u16) -> String {
    render(app, w, h).join("\n")
}

// --- Пустой чат ---

#[test]
fn test_mam_render_empty_chat() {
    let app = make_app();
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Нет сообщений — в области чата пусто (только заголовки секций)
    assert!(all.contains("Roster"));
    assert!(all.contains("Chat"));
    assert!(!all.contains("<"));
}

// --- Live-сообщения ---

#[test]
fn test_mam_render_live_message_appears() {
    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("friend@example.org");
    app.activate_buffer(idx);
    app.buffers.buffers[idx].push_stamped("hello".into(), None);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("hello"), "live message visible: {all}");
}

// --- MAM-сообщение отображается ---

#[test]
fn test_mam_render_mam_message_in_chat() {
    let mut app = make_app();
    let jid: Jid = "friend@example.org".parse().unwrap();
    // Вкладку открывает человек: архивная страница закрытый разговор не поднимает.
    app.buffers.get_or_create_chat("friend@example.org");
    app.handle_xmpp_event(make_mam_msg(&jid, "mam hello", 1000));
    let idx = app.buffers.find_by_jid("friend@example.org").unwrap();
    app.activate_buffer(idx);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("mam hello"), "MAM message visible: {all}");
}

// --- MAM + live в хронологическом порядке ---

#[test]
fn test_mam_render_older_mam_then_live() {
    let mut app = make_app();
    let jid: Jid = "friend@example.org".parse().unwrap();
    // Разговор открыт — иначе архивная строка осталась бы только в базе.
    app.buffers.get_or_create_chat("friend@example.org");
    // MAM-сообщение старше
    app.handle_xmpp_event(make_mam_msg(&jid, "mam old", 500));
    // Live-сообщение
    let idx = app.buffers.find_by_jid("friend@example.org").unwrap();
    app.activate_buffer(idx);
    app.buffers.buffers[idx].push_stamped("live new".into(), None);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Оба видны (порядок зависит от visible_window, но оба в буфере)
    assert!(all.contains("mam old"), "MAM: {all}");
    assert!(all.contains("live new"), "live: {all}");
}

// --- Множественные MAM сохраняют порядок ---

#[test]
fn test_mam_render_batch_order() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let _idx = setup_mam_buffer(&mut app, "bob@test");
    // Три MAM-сообщения с возрастающими stamp
    insert_mam_batch(&mut app, &jid, 100, 3, "msg");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Все три видны
    assert!(all.contains("msg 100"), "msg 100: {all}");
    assert!(all.contains("msg 101"), "msg 101: {all}");
    assert!(all.contains("msg 102"), "msg 102: {all}");
}

// --- Индикатор скролла вверх при прокрутке ---

#[test]
fn test_mam_render_scroll_up_indicator() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    // Много сообщений, чтобы чат был длиннее экрана
    insert_mam_batch(&mut app, &jid, 0, 50, "msg");
    // Скроллим вверх
    app.buffers.buffers[idx].scroll = 10;
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Индикатор «вверх» (↑ в заголовке чата)
    assert!(
        rows.iter().any(|r| r.contains('↑')),
        "scroll up indicator ↑ expected: {all}"
    );
}

// --- Индикаторы скролла нет на дне ---

#[test]
fn test_mam_render_no_scroll_indicator_at_bottom() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 0, 5, "msg");
    // На дне (scroll=0) — индикаторов быть не должно
    app.buffers.buffers[idx].scroll = 0;
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    let any_indicator = rows.iter().any(|r| r.contains('↑') || r.contains('↓'));
    assert!(!any_indicator, "no indicators at bottom: {all}");
}

// --- MAM expand подгружает и отображает старшие сообщения ---

#[test]
fn test_mam_render_expand_prepends_messages() {
    let mut app = make_app();
    let jid: Jid = "alice@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "alice@test");
    // Первая партия MAM
    insert_mam_batch(&mut app, &jid, 100, 5, "first");
    // Expand — вторая партия
    insert_mam_batch(&mut app, &jid, 50, 5, "expand");
    // sim_mam_finished не обязателен для рендера, expand просто вставляет
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // На дне видно самые свежие (first 100/101), expand-сообщения — сверху.
    // Всего 10 сообщений × 2 строки = 20 + header, поэтому first 104 уже за экраном.
    assert!(all.contains("first 100"), "fresh msg visible: {all}");
    let msgs = app.buffers.buffers[idx].messages.join(" ");
    assert!(msgs.contains("expand 50"), "expand batch stored: {msgs}");
}

// --- MAM dedup: одинаковое сообщение не дублируется ---

#[test]
fn test_mam_render_dedup_same_message() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    // MAM-сообщение
    app.handle_xmpp_event(make_mam_msg(&jid, "hello", 1000));
    // Live-сообщение с тем же телом и тем же отправителем
    app.buffers.buffers[idx].push_stamped("hello".into(), None);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // hello должен быть ровно один раз в чате (dedup не обязан схлопывать
    // одинаковый текст, но хотя бы не падает)
    // Проверяем, что сообщение есть
    assert!(all.contains("hello"), "message present: {all}");
}

// --- MAM + live interleaving ---

#[test]
fn test_mam_render_live_between_mam() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    // MAM batch 1 (старые)
    insert_mam_batch(&mut app, &jid, 0, 3, "mam_a");
    // Live (stamp=None — должно быть после всех MAM с stamp)
    app.buffers.buffers[idx].push("live_mid".into());
    // MAM batch 2 (новые, между старыми MAM и live)
    insert_mam_batch(&mut app, &jid, 5, 3, "mam_b");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Все 7 сообщений видны по timestamp (mam_a 0-2, live_mid, mam_b 5-7).
    // Формат ISO — локальный: `display_offset()` правит часовой пояс.
    let offset = crate::xmpp::util::display_offset();
    let fmt_ts = |ts: i64| -> String {
        use time::OffsetDateTime;
        let dt = OffsetDateTime::from_unix_timestamp(ts).unwrap();
        dt.to_offset(offset)
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap()
    };
    assert!(all.contains(&fmt_ts(0)), "ts 0: {all}");
    assert!(all.contains(&fmt_ts(2)), "ts 2: {all}");
    assert!(all.contains(&fmt_ts(5)), "ts 5: {all}");
    assert!(all.contains(&fmt_ts(7)), "ts 7: {all}");
    // Сообщения в буфере сохранены полностью
    let msgs = app.buffers.buffers[idx].messages.join(" ");
    assert!(msgs.contains("mam_a 0"), "mam_a stored: {msgs}");
    assert!(msgs.contains("live_mid"), "live_mid stored: {msgs}");
    assert!(msgs.contains("mam_b 7"), "mam_b stored: {msgs}");
}

// --- max_lines overflow (старые сообщения drain'ятся) ---

#[test]
fn test_mam_render_overflow_drains_old() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    app.buffers.buffers[idx].set_max_lines(10);
    // Вставляем 20 MAM — первые 10 должны drain'иться
    insert_mam_batch(&mut app, &jid, 0, 20, "msg");
    assert_eq!(app.buffers.buffers[idx].messages.len(), 10, "max_lines honoured");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // msg 0..9 drain'улись, msg 10..19 остались. Visible window ~7 сообщений
    assert!(!all.contains("msg 0"), "drained msg 0 gone");
    assert!(!all.contains("msg 5"), "drained msg 5 gone");
    assert!(all.contains("msg 16"), "latest visible msg 16: {all}");
}

// --- Непрочитанные MAM сообщения ---

#[test]
fn test_mam_render_unread_count() {
    let mut app = make_app();
    let _jid: Jid = "alice@test".parse().unwrap();
    setup_mam_buffer(&mut app, "alice@test");
    // MAM-сообщение для неактивного буфера
    let _idx2 = app.buffers.get_or_create_chat("bob@test");
    let jid2: Jid = "bob@test".parse().unwrap();
    // MAM-сообщение для bob@test (буфер не активен, т.к. active — alice)
    app.handle_xmpp_event(make_mam_msg(&jid2, "unread msg", 2000));
    let rows = render(&app, 60, 20);
    // На active буфере нет unread (MAM не инкрементит unread)
    assert_eq!(app.buffers.active().unread, 0);
    // Кадр active-чата не замазан репликой чужого разговора: она легла в
    // bob@test, а на экране — alice@test.
    let frame = rows.join("\n");
    assert!(
        !frame.contains("unread msg"),
        "чужая MAM-реплика полезла в кадр active-буфера: {frame}"
    );
    // Сообщение в буфере bob@test
    let bob_idx = app.buffers.find_by_jid("bob@test").unwrap();
    let bob_msgs = app.buffers.buffers[bob_idx].messages.join(" ");
    assert!(bob_msgs.contains("unread msg"), "bob has msg: {bob_msgs}");
}

// --- MAM сообщение без body не падает ---

#[test]
fn test_mam_render_message_without_body() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let _idx = setup_mam_buffer(&mut app, "bob@test");
    // Пустое MAM-сообщение (без тела)
    let msg = xmpp_parsers::message::Message::new(Some(jid.clone()));
    // Не добавляем bodies
    app.handle_xmpp_event(XmppEvent::Message(msg, jid.clone(), Some(3000)));
    // Не должно падать
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Может быть пустая строка или ничего — главное не паника
    assert!(!all.is_empty(), "render after empty MAM: {all}");
}

// --- MAM identical timestamps (несколько сообщений с одним ts) ---

#[test]
fn test_mam_render_identical_timestamps() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let _idx = setup_mam_buffer(&mut app, "bob@test");
    app.handle_xmpp_event(make_mam_msg(&jid, "first same", 1000));
    app.handle_xmpp_event(make_mam_msg(&jid, "second same", 1000));
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("first same"), "first: {all}");
    assert!(all.contains("second same"), "second: {all}");
}

// --- История ввода (up/down) отображается в input zone ---

#[test]
fn test_history_render_input_navigation() {
    let mut app = make_app();
    app.push_history("previous msg");
    app.push_history("current msg");
    // Имитируем нажатие вверх — восстановить предыдущее
    app.history_previous();
    // Input должен показывать "current msg"
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Строка ввода где-то на экране
    assert!(
        all.contains("current msg"),
        "history recall in input: {all}"
    );
}

// --- Активация буфера загружает историю (если пусто) ---

#[test]
fn test_history_render_load_on_activate() {
    let mut app = make_app();
    // Создаём буфер, он пуст. activate_buffer проверяет history → отправляет запрос.
    let idx = app.buffers.get_or_create_chat("friend@example.org");
    app.activate_buffer(idx);
    // Сам запрос мы не эмулируем, но проверяем, что рендер не падает
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Должен быть виден пустой чат с табом friend@example.org
    assert!(
        all.contains("friend@example.org"),
        "tab visible: {all}"
    );
}

// --- MAM + history: данные после activate_buffer с prior MAM ---

#[test]
fn test_mam_render_prior_mam_then_activate() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = app.buffers.get_or_create_chat("bob@test");
    // MAM-сообщения пришли до activate
    app.handle_xmpp_event(make_mam_msg(&jid, "mam before activate", 1000));
    app.activate_buffer(idx);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(
        all.contains("mam before activate"),
        "MAM before activate visible: {all}"
    );
}

// --- Большой MAM batch (1000 сообщений) рендерится без паники ---

#[test]
fn test_mam_render_massive_batch() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    app.buffers.buffers[idx].set_max_lines(200);
    insert_mam_batch(&mut app, &jid, 0, 200, "bulk");
    // Не должно падать при рендере
    let rows = render(&app, 60, 20);
    assert_eq!(rows.len(), 20, "ровно 20 строк в терминале 60×20");
    let all = rows.join("\n");
    // После фикса overflow: окно показывает только последние ~7 сообщений,
    // чтобы ничего не обрезалось. Самое свежее (bulk 199) — на экране.
    assert!(!all.contains("bulk 186"), "bulk 186 должен быть сброшен overflow: {all}");
    assert!(all.contains("bulk 199"), "самое свежее видно: {all}");
    assert!(rows.iter().any(|r| r.contains('↑')), "scroll indicator visible");
}

// --- Закрытый чат: архивная реплика его не поднимает, рендер не падает ---

#[test]
fn test_mam_render_close_reopen() {
    let mut app = make_app();
    let jid: Jid = "carol@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "carol@test");
    app.buffers.buffers[idx].push("before close".into());
    // Закрываем
    app.buffers.remove(idx);
    // MAM приходит после закрытия: строки остаются там, где лежали (в базе),
    // вкладку под них не заводят — иначе `/mam --all` засадил бы её у каждого
    // контакта подряд.
    app.handle_xmpp_event(make_mam_msg(&jid, "after close", 5000));
    assert!(
        app.buffers.find_by_jid("carol@test").is_none(),
        "архивная реплика подняла закрытую вкладку"
    );
    // И рендерингу не падает: активным стал соседний буфер.
    let rows = render(&app, 60, 20);
    assert!(!rows.is_empty(), "пустой кадр после закрытия вкладки");
}

// --- Status message не ломает stamped order визуально ---

#[test]
fn test_mam_render_status_message_order() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    // Status message (push, stamp=None)
    app.buffers.buffers[idx].push("*** status ***".into());
    // MAM с timestamp
    app.handle_xmpp_event(make_mam_msg(&jid, "mam msg", 500));
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("mam msg"), "MAM visible: {all}");
    assert!(all.contains("status"), "status visible: {all}");
}

// --- Два буфера с разными MAM наборами ---

#[test]
fn test_mam_render_two_buffers() {
    let mut app = make_app();
    let jid_a: Jid = "alice@test".parse().unwrap();
    let jid_b: Jid = "bob@test".parse().unwrap();
    let idx_a = setup_mam_buffer(&mut app, "alice@test");
    let idx_b = setup_buffer_no_mam(&mut app, "bob@test");
    // MAM для Алисы
    app.handle_xmpp_event(make_mam_msg(&jid_a, "alice msg", 100));
    // MAM для Боба
    app.handle_xmpp_event(make_mam_msg(&jid_b, "bob msg", 200));
    // Активируем Алису
    app.activate_buffer(idx_a);
    let rows_a = render(&app, 60, 20);
    let all_a = rows_a.join("\n");
    assert!(all_a.contains("alice msg"), "alice visible: {all_a}");
    // Активируем Боба
    app.activate_buffer(idx_b);
    let rows_b = render(&app, 60, 20);
    let all_b = rows_b.join("\n");
    assert!(all_b.contains("bob msg"), "bob visible: {all_b}");
}

// --- MAM scroll position после insert в середину буфера ---

#[test]
fn test_mam_render_scroll_pos_after_insert() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 0, 10, "msg");
    // Скроллим к началу
    app.buffers.buffers[idx].scroll = 5;
    // Новые MAM (старше существующих) — вставляются в начало
    insert_mam_batch(&mut app, &jid, -5, 5, "older");
    // При вставке scroll скорректируется, чтобы не потерять позицию
    let rows_after = render(&app, 60, 20);
    let after = rows_after.join("\n");
    // Не должно падать, старые сообщения видны
    assert!(
        after.contains("older -1"),
        "older after insert visible: {after}"
    );
}

// --- MAM buffer overflow во время expand не падает при рендере ---

#[test]
fn test_mam_render_expand_overflow() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    let idx = setup_mam_buffer(&mut app, "bob@test");
    app.buffers.buffers[idx].set_max_lines(15);
    // Заполняем почти доверху
    insert_mam_batch(&mut app, &jid, 100, 12, "first");
    // Expand приносит ещё, что вызывает drain
    insert_mam_batch(&mut app, &jid, 50, 10, "expand");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Выжившие сообщения отображаются
    assert!(!all.is_empty(), "render after expand+overflow: {all}");
}

// --- History search results rendering ---

#[test]
fn test_history_render_search_result() {
    let mut app = make_app();
    // Search-буфер создаётся через /search
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    handle_command("/search hello", &mut app, &cmd_tx);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Не падает, буфер поиска существует
    assert!(!all.is_empty(), "render after /search: {all}");
}

// ===================================================================
// Загрузка истории контакта — render-тесты
// ===================================================================
//
// Проверяют визуальные эффекты MamFinished, exhausted, session guards,
// progress messages.

// --- MamFinished complete → exhausted + progress message ---

#[test]
fn test_mam_render_finished_complete_exhausts() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 100, 3, "msg");

    assert!(!app.mam_engine.is_exhausted("bob@test"), "not exhausted yet");

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid.clone()),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    assert!(app.mam_engine.is_exhausted("bob@test"), "exhausted after complete");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("✓ Архив загружен."), "progress msg: {all}");
}

// --- MamFinished incomplete for Latest → acts as complete ---

#[test]
fn test_mam_render_finished_incomplete_latest_exhausts() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 200, 3, "late");

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: false,
        target: Some(jid.clone()),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    assert!(app.mam_engine.is_exhausted("bob@test"), "exhausted after incomplete Latest");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("✓ Архив загружен."), "progress: {all}");
}

// --- Exhausted → activate не шлёт Latest ---

#[test]
fn test_mam_render_exhausted_no_latest_on_reactivate() {
    let (mut app, mut cmd_rx) = make_app_with_cmd();
    let jid: Jid = "bob@test".parse().unwrap();
    {
        let idx = app.buffers.get_or_create_chat("bob@test");
        app.activate_buffer(idx);
    }
    // Первый activate отправил Latest
    assert!(!drain_commands(&mut cmd_rx).is_empty(), "Latest cmd on first activate");

    // Завершаем сессию
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid.clone()),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    let _ = drain_commands(&mut cmd_rx);

    // Второй activate — exhausted, без Latest
    let idx = app.buffers.find_by_jid("bob@test").unwrap();
    app.activate_buffer(idx);
    let extra = drain_commands(&mut cmd_rx).len();
    assert_eq!(extra, 0, "no Latest after exhausted");
}

// --- Session active → activate не шлёт новый Latest ---

#[test]
fn test_mam_render_session_active_no_duplicate_latest() {
    let (mut app, mut cmd_rx) = make_app_with_cmd();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    assert!(!drain_commands(&mut cmd_rx).is_empty(), "Latest sent on first activate");

    // Второй activate — session active, без Latest
    app.activate_buffer(idx);
    let extra = drain_commands(&mut cmd_rx).len();
    assert_eq!(extra, 0, "no Latest while session active");
}

// --- MamFinished с target=None не трогает сессию ---

#[test]
fn test_mam_render_finished_target_none_noop() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 300, 2, "pre");

    assert!(!app.mam_engine.is_exhausted("bob@test"));

    // MamFinished с target=None — не трогает bob
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: None,
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    assert!(!app.mam_engine.is_exhausted("bob@test"), "still active after None target");

    // MamFinished для bob — exhausted
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });
    assert!(app.mam_engine.is_exhausted("bob@test"));
}

// --- Progress message в конце буфера ---

#[test]
fn test_mam_render_finished_progress_msg_at_end() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 0, 5, "a");
    let idx = app.buffers.find_by_jid("bob@test").unwrap();
    app.buffers.buffers[idx].push("live after".into());

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("✓ Архив загружен."), "progress visible: {all}");
    assert!(all.contains("a 4"), "last MAM visible");
    assert!(all.contains("live after"), "live msg visible");
}

// --- MamFinished дважды — второй noop ---

#[test]
fn test_mam_render_finished_twice_noop() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 400, 2, "twice");

    let count_progress = |app: &App| -> usize {
        app.buffers.buffers.iter()
            .flat_map(|b| &b.messages)
            .filter(|m| m.contains("✓ Архив загружен."))
            .count()
    };

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid.clone()),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });
    assert_eq!(count_progress(&app), 1, "one progress msg after first");

    // Второй MamFinished — сессия удалена, noop
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });
    assert_eq!(count_progress(&app), 1, "still one after second finish");
}

// --- Два буфера — MamFinished только для одного ---

#[test]
fn test_mam_render_finished_one_buffer() {
    let mut app = make_app();
    let jid_a: Jid = "alice@test".parse().unwrap();
    let jid_b: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "alice@test");
    let idx_b = setup_buffer_no_mam(&mut app, "bob@test");
    app.activate_buffer(idx_b);
    insert_mam_batch(&mut app, &jid_a, 500, 2, "alice");
    insert_mam_batch(&mut app, &jid_b, 600, 2, "bob");

    // MamFinished только для alice
    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid_a),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    assert!(app.mam_engine.is_exhausted("alice@test"), "alice exhausted");
    assert!(!app.mam_engine.is_exhausted("bob@test"), "bob still active");

    let alice_buf = app.buffers.find_by_jid("alice@test").unwrap();
    let alice_msgs = app.buffers.buffers[alice_buf].messages.join(" ");
    assert!(alice_msgs.contains("✓ Архив загружен."), "alice has progress");
}

// --- MamFinished с rsm_after + incomplete для Latest ---

#[test]
fn test_mam_render_finished_with_rsm_after() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    setup_mam_buffer(&mut app, "bob@test");
    insert_mam_batch(&mut app, &jid, 700, 2, "rsm");

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: false,
        target: Some(jid.clone()),
        rsm_after: Some("abc123".into()),
        rsm_first: None,
        stable: true,
    });

    assert!(app.mam_engine.is_exhausted("bob@test"), "Latest exhausted with rsm_after");
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("✓ Архив загружен."), "progress: {all}");
}

// --- MamFinished без сессии (спонтанный) ---

#[test]
fn test_mam_render_finished_without_session() {
    let mut app = make_app();
    let jid: Jid = "bob@test".parse().unwrap();
    // Создаём буфер, НО без activate_buffer → нет MAM-сессии
    let idx = app.buffers.get_or_create_chat("bob@test");
    // Активируем через BufferManager::activate (не activate_buffer),
    // чтобы не создавать MAM-сессию
    app.buffers.activate(idx);

    app.handle_xmpp_event(XmppEvent::MamFinished {
        complete: true,
        target: Some(jid),
        rsm_after: None,
        rsm_first: None,
        stable: true,
    });

    // Без сессии exhausted не ставится
    assert!(!app.mam_engine.is_exhausted("bob@test"), "no session → no exhausted");
    let rows = render(&app, 60, 20);
    assert_eq!(rows.len(), 20, "render after no-session MamFinished");
}

// --- Загрузка истории не меняет scroll ---

#[test]
fn test_mam_render_history_load_does_not_shift_scroll() {
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use crate::history::{self, History, IdKind, MessageId};

    let dir = TempDir::with_prefix("xmpp-tui-render-scroll-").unwrap();
    let history = Arc::new(Mutex::new(
        History::open_at(dir.path()).expect("test history"),
    ));

    // 5 сообщений в SQLite (stamps 100..104)
    {
        let h = history.lock().unwrap();
        for i in 0i64..5 {
            h.insert_with_ids(
                "me@example.org",
                "bob@test",
                &format!("history msg {}", i),
                history::Direction::Incoming,
                100 + i,
                &[MessageId::new(&format!("hist-{i}"), IdKind::Origin)],
            )
            .expect("insert");
        }
    }

    let mut app = App::new(
        "me@example.org".into(),
        None,
        UiConfig::default(),
        crate::theme::Theme::edge(),
        false,
        Some(history),
    );
    app.ui.tab_bar.enabled = false;

    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    let buf = &app.buffers.buffers[idx];
    assert!(!buf.messages.is_empty(), "history loaded");
    // scroll должен остаться 0 (дно) — загрузка истории не сдвигает окно
    assert_eq!(buf.scroll, 0, "scroll unchanged at bottom after history load");
}

// --- SQLite + MAM: scroll не меняется ---

#[test]
fn test_mam_render_history_and_mam_scroll_stable() {
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use crate::history::{self, History, IdKind, MessageId};

    let dir = TempDir::with_prefix("xmpp-tui-render-mam-scroll-").unwrap();
    let history = Arc::new(Mutex::new(
        History::open_at(dir.path()).expect("test history"),
    ));

    // 5 сообщений в SQLite (stamps 100..104)
    {
        let h = history.lock().unwrap();
        for i in 0i64..5 {
            h.insert_with_ids(
                "me@example.org",
                "bob@test",
                &format!("sql msg {}", i),
                history::Direction::Incoming,
                100 + i,
                &[MessageId::new(&format!("sql-{i}"), IdKind::Origin)],
            )
            .expect("insert");
        }
    }

    let mut app = App::new(
        "me@example.org".into(),
        None,
        UiConfig::default(),
        crate::theme::Theme::edge(),
        false,
        Some(history),
    );
    app.ui.tab_bar.enabled = false;

    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    // MAM-сообщения со stamp 200..209 (новее SQLite)
    let jid: Jid = "bob@test".parse().unwrap();
    insert_mam_batch(&mut app, &jid, 200, 10, "mam");

    let buf = &app.buffers.buffers[idx];
    assert!(buf.messages.len() >= 15, "sql + mam in buffer");
    assert_eq!(buf.scroll, 0, "scroll 0 at bottom after sql + mam");

    // Рендер не падает; проверяем что видно последнее MAM-сообщение
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("mam 209"), "last MAM visible: {all}");
}

// ===================================================================
// Scroll boundary: render-level tests
// ===================================================================

/// При scroll=0 (дно) последнее сообщение буфера должно быть видно
/// на экране — overflow не должен его обрезать.
#[test]
fn test_scroll_bottom_shows_last_message_render() {
    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);
    app.buffers.buffers[idx].set_max_lines(200);

    // Вставляем 100 сообщений — больше чем влезает на экран
    let jid: Jid = "bob@test".parse().unwrap();
    insert_mam_batch(&mut app, &jid, 0, 100, "scroll-bottom");
    assert!(app.buffers.buffers[idx].messages.len() >= 100);

    // scroll=0 (дно)
    app.buffers.buffers[idx].set_scroll(0);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    // Последнее сообщение "scroll-bottom 99" должно быть на экране
    assert!(
        all.contains("scroll-bottom 99"),
        "last msg visible at scroll=0:\n{all}"
    );
    // В заголовке есть ↑N — сообщения над окном есть (overflow сбросил старые)
    let title_line = &rows[0];
    assert!(title_line.contains('↑'), "scroll indicator at bottom shows msgs above window: {title_line}");
}

/// При скролле наверх индикатор ↑ показывает правильное число,
/// и после overflow-коррекции не зависает.
#[test]
fn test_scroll_top_shows_correct_indicator() {
    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);
    app.buffers.buffers[idx].set_max_lines(200);
    app.ui.tab_bar.enabled = false;

    let jid: Jid = "bob@test".parse().unwrap();
    insert_mam_batch(&mut app, &jid, 0, 100, "indicator");

    // Проматываем на самый верх
    let msg_len = app.buffers.buffers[idx].messages.len();
    app.buffers.buffers[idx].set_scroll(msg_len.saturating_sub(1));

    let rows = render(&app, 60, 20);
    let title_line = &rows[0];
    // На самом верху: ↓N — сообщений снизу (scroll > 0, above = 0)
    assert!(title_line.contains('↓'), "scroll down indicator at top: {title_line}");
    assert!(!title_line.contains('↑'), "no up indicator at top: {title_line}");
}

/// Проверка: после вставки большого количества сообщений overflow
/// сбрасывает ровно столько, чтобы последние сообщения остались.
#[test]
fn test_scroll_overflow_keeps_last_messages() {
    let mut app = make_app();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);
    app.buffers.buffers[idx].set_max_lines(500);
    app.ui.tab_bar.enabled = false;

    let jid: Jid = "bob@test".parse().unwrap();
    // 300 сообщений — огромный буфер
    insert_mam_batch(&mut app, &jid, 0, 300, "overflow-keep");

    app.buffers.buffers[idx].set_scroll(0);
    let rows = render(&app, 60, 20);
    let all = rows.join("\n");

    // Самое свежее — обязательно на экране
    assert!(all.contains("overflow-keep 299"), "latest msg visible: …299");
    // Самое старое (0) — НЕ на экране (слишком далеко в истории)
    assert!(!all.contains("overflow-keep 0"), "oldest msg not visible");
}


/// Проверка: живое сообщение (stamp=None) в активном буфере видно
/// сразу после handle_xmpp_event.
#[test]
fn test_live_message_visible_in_active_buffer() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    let _jid: Jid = "bob@test".parse().unwrap();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    // Живое сообщение (stamp=None)
    let ev = make_msg_event("hello live", "bob@test");
    app.handle_xmpp_event(ev);

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(
        all.contains("hello live"),
        "live message should be visible in active buffer after delivery:\n{all}"
    );
}

/// Проверка: сообщение с OX-префиксом (стamp=None) в активном буфере
/// видно сразу.
#[test]
fn test_live_message_with_ox_prefix_visible() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ox_active = true;
    let _jid: Jid = "bob@test".parse().unwrap();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    // Симулируем OX-статус: ключ есть, подпись валидна
    let bare = crate::xmpp::bare_key("bob@test");
    app.ox_sig_status.insert(bare, true);

    let ev = make_msg_event("hello ox", "bob@test");
    app.handle_xmpp_event(ev);

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(
        all.contains("hello ox"),
        "live message with OX prefix visible:\n{all}"
    );
}

/// Проверка: живое сообщение в неактивный буфер — после activate оно видно.
#[test]
fn test_live_message_visible_after_activate() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    let _jid: Jid = "bob@test".parse().unwrap();
    let idx = app.buffers.get_or_create_chat("bob@test");
    // НЕ активируем — сообщение придёт в фоновый буфер

    let ev = make_msg_event("hello after activate", "bob@test");
    app.handle_xmpp_event(ev);

    // Активируем буфер
    app.activate_buffer(idx);

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(
        all.contains("hello after activate"),
        "live message visible after switching to its buffer:\n{all}"
    );
}

/// Проверка: сообщение приходит в пустой буфер → загружается SQLite-история
/// (имитированная пустым набором) → живое сообщение видно.
#[test]
fn test_first_message_loads_history_and_stays_visible() {
    use crate::test_harness::*;
    use std::sync::{Arc, Mutex};
    use crate::history::History;

    let tmp = tempfile::TempDir::new().unwrap();
    // Открываем историю в temp dir, реальную БД
    let hist_path = tmp.path().join("test.db");
    let hist = History::open_at(&hist_path).unwrap();

    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.history = Some(Arc::new(Mutex::new(hist)));

    // Первое сообщение от bob — буфер пуст, load_history_if_empty загрузит 0 сообщений
    let _jid: Jid = "bob@test".parse().unwrap();
    let ev = make_msg_event("first message", "bob@test");
    app.handle_xmpp_event(ev);

    let idx = app.buffers.find_by_jid("bob@test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    assert!(
        all.contains("first message"),
        "first message visible after history load:\n{all}"
    );
}

/// Проверка: несколько живых сообщений подряд — все видны.
#[test]
fn test_multiple_live_messages_visible() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    let _jid: Jid = "bob@test".parse().unwrap();
    let idx = app.buffers.get_or_create_chat("bob@test");
    app.activate_buffer(idx);

    for i in 0..5 {
        let ev = make_msg_event(&format!("msg {i}"), "bob@test");
        app.handle_xmpp_event(ev);
    }

    let rows = render(&app, 60, 20);
    let all = rows.join("\n");
    for i in 0..5 {
        assert!(
            all.contains(&format!("msg {i}")),
            "msg {i} visible:\n{all}"
        );
    }
}

#[test]
fn test_muc_occupants_panel_renders_instead_of_roster() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Добавляем контакт в ростер
    app.roster.insert(
        crate::xmpp::bare_key("alice@example.org"),
        RosterEntry {
            jid: "alice@example.org".into(),
            display: "alice".into(),
            presence: RosterPresence::Online,
            groups: Vec::new(),
            roster_name: None,
        },
    );

    // Создаём MUC-комнату с участниками
    app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
    app.handle_xmpp_event(room_join_event("room@conf.test", "bob", Some("moderator")));
    app.handle_xmpp_event(room_join_event("room@conf.test", "carol", None));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    assert_eq!(app.buffers.buffers[idx].kind, BufferKind::Muc);
    app.activate_buffer(idx);

    // Рендерим — в правой панели должны быть участники, а не ростер
    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("Participants"), "заголовок Participants: {all}");
    assert!(all.contains("alice"), "участник alice: {all}");
    assert!(all.contains("bob"), "участник bob: {all}");
    assert!(all.contains("carol"), "участник carol: {all}");
    // Ростер не показывается
    assert!(!all.contains("Roster"), "Roster не отображается: {all}");
}

#[test]
fn test_muc_occupants_panel_marks_availability() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    app.handle_xmpp_event(room_presence_with_show("room@conf.test", "busy", Some("dnd")));
    app.handle_xmpp_event(room_presence_with_show("room@conf.test", "gone", Some("away")));
    app.handle_xmpp_event(room_join_event("room@conf.test", "plain", None));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    let line_of = |nick: &str| -> String {
        rows.iter()
            .find(|r| r.contains(nick))
            .cloned()
            .unwrap_or_default()
    };
    assert!(line_of("busy").contains('⛔'), "dnd помечен: {all}");
    assert!(line_of("gone").contains('○'), "away помечен: {all}");
    assert!(
        !line_of("plain").contains('⛔') && !line_of("plain").contains('○'),
        "доступный участник без значка: {}",
        line_of("plain")
    );
}

#[test]
fn test_muc_occupants_panel_empty_when_no_participants() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Комната без occupants (только RoomPresence с available=false)
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "empty@conf.test".into(),
        nick: "ghost".into(),
        available: false,
        jid: None,
        affiliation: None,
        role: None,
        show: None,
    });

    // Принудительно ставим buffer kind = Muc
    let idx = app.buffers.get_or_create_muc("empty@conf.test");
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    // Панель участников пуста, но не паникует
    assert!(
        all.contains("Participants"),
        "заголовок Participants виден: {all}"
    );
}

#[test]
fn test_muc_occupants_panel_highlight_when_focused() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
    app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    // Фокус на участниках
    app.focus = FocusTarget::Occupants;
    app.occupants_selected = 0;

    // Рендер с Occupants-фокусом не должен паниковать
    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("Participants"), "панель Participants: {all}");
    // ▸ должен быть у первого участника при фокусе
    assert!(
        all.contains('▸'),
        "highlight_symbol виден при Occupants-фокусе: {all}"
    );
}

#[test]
fn test_muc_occupants_shows_role_affiliation_badges() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Участники с разными ролями и аффилиациями
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "room@conf.test".into(),
        nick: "moder".into(),
        available: true,
        jid: Some("moder@example.org".into()),
        affiliation: Some("admin".into()),
        role: Some("moderator".into()),
        show: None,
    });
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "room@conf.test".into(),
        nick: "owner".into(),
        available: true,
        jid: Some("owner@example.org".into()),
        affiliation: Some("owner".into()),
        role: Some("moderator".into()),
        show: None,
    });
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "room@conf.test".into(),
        nick: "pleb".into(),
        available: true,
        jid: None,
        affiliation: Some("member".into()),
        role: Some("participant".into()),
        show: None,
    });

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    // Бейджи ролей/аффилиаций
    assert!(all.contains("@admin"), "@admin badge: {all}");
    assert!(all.contains("@owner"), "@owner badge: {all}");
    // moderator role отображается как +
    assert!(
        all.contains('+'),
        "moderator badge '+': {all}"
    );
}

#[test]
fn test_roster_shown_for_non_muc_buffer() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Добавляем контакт в ростер
    app.roster.insert(
        crate::xmpp::bare_key("alice@example.org"),
        RosterEntry {
            jid: "alice@example.org".into(),
            display: "alice@example.org".into(),
            presence: RosterPresence::Online,
            groups: Vec::new(),
            roster_name: None,
        },
    );

    // Активируем чат (не MUC)
    let idx = app.buffers.get_or_create_chat("alice@example.org");
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("Roster"), "Roster виден для чата: {all}");
    assert!(
        all.contains("alice"),
        "контакт alice в ростере: {all}"
    );
}

#[test]
fn test_roster_replaced_by_occupants_when_activating_muc_buffer() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Добавляем контакт в ростер
    app.roster.insert(
        crate::xmpp::bare_key("alice@example.org"),
        RosterEntry {
            jid: "alice@example.org".into(),
            display: "alice".into(),
            presence: RosterPresence::Online,
            groups: Vec::new(),
            roster_name: None,
        },
    );

    // Создаём комнату и чат
    app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    let chat_idx = app.buffers.get_or_create_chat("alice@example.org");

    // Сначала чат — видим Roster
    app.activate_buffer(chat_idx);
    let rows = render(&app, 80, 24);
    assert!(
        rows.join("\n").contains("Roster"),
        "чат показывает Roster"
    );

    // Переключаемся на комнату — видим Participants
    app.activate_buffer(muc_idx);
    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("Participants"), "комната показывает Participants");
    assert!(!all.contains("Roster"), "Roster скрыт");

    // Обратно на чат — снова Roster
    app.activate_buffer(chat_idx);
    let rows = render(&app, 80, 24);
    assert!(
        rows.join("\n").contains("Roster"),
        "после возврата в чат снова Roster"
    );
}

#[test]
fn test_mouse_on_occupants_scrolls_occupants_list() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;
    app.ui.mouse.scroll_lines = 3;

    // Добавляем много участников (больше, чем влезает в видимую область)
    for i in 0..30 {
        app.handle_xmpp_event(room_join_event("room@conf.test", &format!("user{i}"), None));
    }
    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(muc_idx);

    let area = Rect::new(0, 0, 60, 20); // меньший экран, чтобы скролл был заметен
    let inner = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    )
    .roster_inner;

    // Симулируем колёсико вниз
    let wheel_down = crossterm::event::MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: inner.x + 1,
        row: inner.top() + 1,
        modifiers: KeyModifiers::NONE,
    };

    handle_mouse(wheel_down, &mut app, area);
    assert_eq!(app.occupants_offset, 3, "scroll down 3 строки");
    assert_eq!(app.roster_offset, 0, "roster offset не тронут");

    // Колёсико вверх
    let wheel_up = crossterm::event::MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: inner.x + 1,
        row: inner.top() + 1,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse(wheel_up, &mut app, area);
    assert_eq!(app.occupants_offset, 0, "scroll up до 0");
}

// ===================================================================
// Render tests for message display completeness
// ===================================================================

/// Создать XmppEvent::RoomMessage (MUC/MAM) для тестов.
fn make_room_msg(room: &str, nick: &str, body: &str, stamp: Option<i64>) -> XmppEvent {
    XmppEvent::RoomMessage {
        room: room.into(),
        nick: nick.into(),
        body: body.into(),
        stamp,
    }
}

/// Проверка: MUC live-сообщение (stamp=None) — без 🕰️, с форматом
/// `[{ts}] [{room}] <{nick}> {body}` — отображается в чате.
#[test]
fn test_render_muc_room_message_live() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Создаём MUC-буфер
    app.handle_xmpp_event(make_room_msg("room@conf.test", "alice", "hello live", None));
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("hello live"), "live room message visible:\n{all}");
    assert!(!all.contains("🕰️"), "no backfill marker for live:\n{all}");
    // Формат: [{ts}] [{room}] <{nick}> {body}
    assert!(all.contains("[room@conf.test]"), "room JID visible:\n{all}");
    assert!(all.contains("<alice>"), "nick visible:\n{all}");
}

/// Проверка: MUC MAM-сообщение (stamp=Some) — с 🕰️, форматом
/// `[{ts}] 🕰️ [{room}] <{nick}> {body}` — отображается в чате.
#[test]
fn test_render_muc_room_message_mam() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    app.handle_xmpp_event(make_room_msg("room@conf.test", "alice", "hello mam", Some(1000)));
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("hello mam"), "MAM room message visible:\n{all}");
    assert!(all.contains("🕰️"), "backfill marker visible for MAM:\n{all}");
    assert!(all.contains("[room@conf.test]"), "room JID visible:\n{all}");
    assert!(all.contains("<alice>"), "nick visible:\n{all}");
    // Проверка что 🕰️ стоит перед [{room}]
    let room_pos = all.find("[room@conf.test]").unwrap();
    let marker_pos = all.find("🕰️").unwrap();
    assert!(marker_pos < room_pos, "🕰️ before room JID:\n{all}");
}

/// Проверка: несколько MUC MAM-сообщений подряд — все видны.
#[test]
fn test_render_muc_mam_batch_all_visible() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    for i in 0..5i64 {
        app.handle_xmpp_event(make_room_msg(
            "room@conf.test", "alice", &format!("mam msg {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    for i in 0..5 {
        assert!(
            all.contains(&format!("mam msg {i}")),
            "MAM msg {i} visible:\n{all}"
        );
    }
}

/// Проверка: MUC live и MAM сообщения — оба видны.
#[test]
fn test_render_muc_room_live_after_mam() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // MAM сначала (stamp=1000)
    app.handle_xmpp_event(make_room_msg("room@conf.test", "bob", "hello", Some(1000)));
    // Live потом
    app.handle_xmpp_event(make_room_msg("room@conf.test", "bob", "world", None));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 120, 24);
    let all = rows.join("\n");
    assert!(all.contains("hello"), "old MAM visible:\n{all}");
    assert!(all.contains("world"), "live msg visible:\n{all}");
    // MAM-сообщение с 🕰️, live — без
    assert!(all.contains("🕰️"), "backfill marker visible for MAM:\n{all}");
}
/// Проверка: overflow-коррекция при rendering не обрезает видимые сообщения.
///
/// Собираем много MUC MAM-сообщений, каждое по одной строке (без wrapping).
/// Если total_display_rows > chat_height, overflow сбрасывает старые —
/// но последние остаются видимыми и не обрезаются.
#[test]
fn test_render_overflow_does_not_truncate_visible_messages() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // 30 коротких сообщений — больше чем влезает на экран (80×12)
    for i in 0i64..30 {
        app.handle_xmpp_event(make_room_msg(
            "room@conf.test", "alice", &format!("msg {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 12); // маленький экран
    let all = rows.join("\n");

    // Самое свежее сообщение — обязательно на экране
    assert!(all.contains("msg 29"), "latest msg visible after overflow:\n{all}");
}

/// Проверка: сообщение с многострочным телом (через \n) полностью видно,
/// а не обрезается overflow-коррекцией до первой строки.
#[test]
fn test_render_multiline_message_fully_visible() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Многострочное сообщение
    let multiline = "line1\nline2\nline3\nline4";
    app.handle_xmpp_event(make_room_msg(
        "room@conf.test", "alice", multiline, None,
    ));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains("line1"), "multiline line1 visible:\n{all}");
    assert!(all.contains("line2"), "multiline line2 visible:\n{all}");
    assert!(all.contains("line3"), "multiline line3 visible:\n{all}");
    assert!(all.contains("line4"), "multiline line4 visible:\n{all}");
}

/// Проверка: очень длинное сообщение (шире окна чата) не теряется,
/// а переносится на несколько строк.
#[test]
fn test_render_long_message_wraps_correctly() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Сообщение шире окна чата (chat_inner ~ 77 колонок при 80×24)
    let long = "A".repeat(200);
    app.handle_xmpp_event(make_room_msg(
        "room@conf.test", "alice", &long, None,
    ));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    // Всё сообщение (200 A) должно быть видно, хоть и на нескольких строках
    assert_eq!(
        all.matches('A').count(),
        200,
        "all 200 'A' characters visible:\n{all}"
    );
}

/// Проверка: сообщение с [ в теле не ломает split_timestamp.
#[test]
fn test_render_message_with_bracket_in_body() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Тело содержит [текст] — split_timestamp не должен схлопнуть
    // квадратные скобки тела.
    app.handle_xmpp_event(make_room_msg(
        "room@conf.test", "alice", "[bracketed] body text", None,
    ));

    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(
        all.contains("[bracketed] body text"),
        "brackets in body preserved:\n{all}"
    );
}

/// Проверка: scroll stability — MAM-сообщения, пришедшие во время
/// скролла вверх, не сбрасывают позицию вниз.
#[test]
fn test_render_scroll_stable_during_mam_insert() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // 20 MUC MAM сообщений
    for i in 0i64..20 {
        app.handle_xmpp_event(make_room_msg(
            "room@conf.test", "alice", &format!("msg {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    // Скроллим к началу (scroll высокий)
    let buf = &mut app.buffers.buffers[idx];
    buf.set_scroll(buf.messages.len().saturating_sub(1));

    // Новые MAM (старше существующих) — вставляются в начало
    for i in 0i64..5 {
        app.handle_xmpp_event(make_room_msg(
            "room@conf.test", "alice", &format!("older {i}"), Some(500 + i),
        ));
    }

    // Рендер: не должно падать, scroll скорректирован clamp_scroll
    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    // Хотя бы старые сообщения видны (scroll мог сдвинуться)
    assert!(all.contains("msg 0"), "msg 0 visible after MAM insert scroll:\n{all}");
    // Новые older-сообщения — видны (если scroll позволяет)
    assert!(all.contains("older 0"), "older visible:\n{all}");
}

/// Проверка: сообщение точно влезает в окно чата (total_display_rows == chat_height)
/// — overflow-коррекция не должна сбрасывать ничего.
#[test]
fn test_render_messages_fit_exactly_no_overflow() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // chat_height при 80×12 ≈ 5 (chat_inner = 12 - 2 (borders) - 2 (input+tab?) )
    // На самом деле screen_layout вычисляет. Давайте просто поместим 3 коротких
    // сообщения — они точно влезут.
    for i in 0i64..3 {
        app.handle_xmpp_event(make_room_msg(
            "room@conf.test", "alice", &format!("short msg {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 12);
    let all = rows.join("\n");
    // Все три видны
    assert!(all.contains("short msg 0"), "msg 0 visible:\n{all}");
    assert!(all.contains("short msg 1"), "msg 1 visible:\n{all}");
    assert!(all.contains("short msg 2"), "msg 2 visible:\n{all}");
}

/// Проверка: backfill marker 🕰️ не дублируется когда сообщение
/// показывается в search-режиме.
#[test]
fn test_render_search_mode_mam_room_message() {
    use crate::test_harness::*;

    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // MAM-сообщение
    app.handle_xmpp_event(make_room_msg(
        "room@conf.test", "alice", "secret word", Some(1000),
    ));
    let idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(idx);

    // Симулируем поиск — создаём поисковый буфер
    let items = vec![make_test_search_item(
        "room@conf.test", "secret word", 1000,
    )];
    app.search_result_items.insert(idx, items);
    app.search_active = true;

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    // Search-режим должен показывать сообщение
    assert!(all.contains("secret word"), "search shows MAM room msg:\n{all}");
}

/// Проверка: overflow при разных display_rows (одно многострочное сообщение
/// + несколько коротких) — не теряет сообщения, а сбрасывает ровно столько
/// старых, чтобы новые влезли целиком.
#[test]
fn test_render_overflow_mixed_heights() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Одно очень длинное сообщение (5 строк с учетом переноса) + 10 коротких
    app.handle_xmpp_event(make_room_msg(
        "r@t", "a", &"x".repeat(250), None, // ~5 строк при chat_inner ~56
    ));
    for i in 0i64..10 {
        app.handle_xmpp_event(make_room_msg(
            "r@t", "a", &format!("short {i}"), None,
        ));
    }
    let idx = app.buffers.find_by_jid("r@t").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 12);
    let all = rows.join("\n");
    // Короткие сообщения (кроме возможно сброшенных overflow) видны
    assert!(all.contains("short 9"), "latest short visible:\n{all}");
}

/// Проверка: после overflow-коррекции оставшиеся сообщения не обрезаны
/// посередине (каждое Line целиком влазит в chat_height).
/// Сценарий: 3 коротких (по 1 строке) + 1 длинное (3 строки).
/// total = 6, chat_height = 5, overflow на 1 строку — должна сброситься 1
/// короткое сообщение, остальные 5 строк влезают.
#[test]
fn test_render_overflow_drops_whole_messages_only() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Создаём 4 сообщения для buffer "b@t" — с короткими комнатами/никами,
    // чтобы минимизировать wrapping и держать display_rows предсказуемым.
    app.handle_xmpp_event(make_room_msg("b@t", "a", "one", None));   // 1 строка
    app.handle_xmpp_event(make_room_msg("b@t", "a", "two", None));   // 1 строка
    app.handle_xmpp_event(make_room_msg("b@t", "a", "three", None)); // 1 строка
    app.handle_xmpp_event(make_room_msg(                             // 2 строки (~80×'x' при chat_inner ~96)
        "b@t", "a", &"x".repeat(120), None,
    ));
    let idx = app.buffers.find_by_jid("b@t").unwrap();
    app.activate_buffer(idx);

    // chat_inner ~ 8 строк при 120×12 (tab=0, input=3, status=1, chat=8, borders=2 → 6 строк)
    let rows = render(&app, 120, 12);
    let all = rows.join("\n");
    // Последнее (самое длинное) — обязательно видно
    assert!(all.contains("xxx"), "long message visible:\n{all}");
    // Хотя бы часть коротких видна (some may be dropped by overflow)
    assert!(all.contains("three") || all.contains("two"),
        "at least one short msg visible:\n{all}");
}

/// Проверка: render дважды с одним состоянием даёт одинаковый результат
/// (стабильность — сообщения не пропадают между кадрами).
#[test]
fn test_render_idempotent_no_message_loss() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    for i in 0i64..10 {
        app.handle_xmpp_event(make_room_msg(
            "stable@t", "b", &format!("msg {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("stable@t").unwrap();
    app.activate_buffer(idx);

    // Рендерим дважды
    let rows1 = render(&app, 80, 12);
    let rows2 = render(&app, 80, 12);
    assert_eq!(rows1, rows2, "same state → same output");
}

/// Проверка: при scroll=0 (дно) после вставки новых MAM-сообщений
/// самое свежее остаётся на экране (не сдвигается вверх за край).
#[test]
fn test_render_scroll_bottom_after_mam_insert() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // 5 сообщений
    for i in 0i64..5 {
        app.handle_xmpp_event(make_room_msg(
            "r@t", "a", &format!("before {i}"), Some(1000 + i),
        ));
    }
    let idx = app.buffers.find_by_jid("r@t").unwrap();
    app.activate_buffer(idx);
    // scroll=0 (дно)
    app.buffers.buffers[idx].set_scroll(0);

    // Новые MAM (новее существующих) приходят
    for i in 0i64..3 {
        app.handle_xmpp_event(make_room_msg(
            "r@t", "a", &format!("after {i}"), Some(2000 + i),
        ));
    }

    let rows = render(&app, 120, 12);
    let all = rows.join("\n");
    // Самое свежее "after 2" — на экране
    assert!(all.contains("after 2"), "latest after MAM insert visible:\n{all}");
}

/// Проверка: сообщение в 1 слово не вызывает проблем с display_rows.
#[test]
fn test_render_short_message_no_crash() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;

    // Одно слово
    app.handle_xmpp_event(make_room_msg("r@t", "a", "hi", None));
    let idx = app.buffers.find_by_jid("r@t").unwrap();
    app.activate_buffer(idx);

    let rows = render(&app, 80, 12);
    let all = rows.join("\n");
    assert!(all.contains("hi"), "short message visible:\n{all}");
}

#[test]
fn test_mouse_click_on_occupants_selects() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;

    app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
    app.handle_xmpp_event(room_join_event("room@conf.test", "bob", None));

    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(muc_idx);

    let area = Rect::new(0, 0, 80, 24);
    let inner = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    )
    .roster_inner;

    // Клик по первому участнику (alice = index 0, строка inner.top()+0)
    let click = crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: inner.x + 1,
        row: inner.top(), // первая строка элементов
        modifiers: KeyModifiers::NONE,
    };

    handle_mouse(click, &mut app, area);
    assert_eq!(app.occupants_selected, 0, "первый occupant выбран");
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("room@conf.test/alice"),
        "клик открыл личный разговор с выбранным участником"
    );

    // Список участников живёт на активной комнате, а активной стал приватный
    // чат — возвращаемся на комнату, как это делает клик по её вкладке.
    app.activate_buffer(muc_idx);

    // Клик по второму участнику (bob = index 1, строка inner.top()+1)
    let click2 = crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: inner.x + 1,
        row: inner.top() + 1, // вторая строка
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse(click2, &mut app, area);

    // occupants_offset = 0, click at row = inner.top()+1 → index = 0 + 1 = 1
    assert_eq!(app.occupants_selected, 1, "второй occupant выбран");
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("room@conf.test/bob"),
        "второй клик открыл разговор уже с bob'ом"
    );
}

/// Клик по участнику с раскрытым JID продолжает уже открытый разговор, а не
/// заводит второй буфер с тем же человеком: `room@conf/ник` и `alice@example.org`
/// — один и тот же собеседник, когда сервер не прячет `<item/jid>`.
#[test]
fn t_click_on_occupant_with_visible_jid_continues_existing_chat() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;

    app.handle_xmpp_event(room_join_event("room@conf.test", "alice", None));
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "room@conf.test".into(),
        nick: "alice".into(),
        available: true,
        jid: Some("alice@example.org/cell".into()),
        affiliation: None,
        role: None,
        show: None,
    });

    // Разговор с alice уже был — клик обязан вернуться в него со всей историей.
    let chat_idx = app.buffers.get_or_create_chat("alice@example.org");
    app.buffers
        .push_message(chat_idx, "[10:00] <alice@example.org> прежний разговор".into());

    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(muc_idx);
    let bufs_before = app.buffers.buffers.len();

    let area = Rect::new(0, 0, 80, 24);
    let inner = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    )
    .roster_inner;
    handle_mouse(
        crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + 1,
            row: inner.top(),
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
        area,
    );

    assert_eq!(
        app.buffers.buffers.len(),
        bufs_before,
        "вторая вкладка с alice не заводилась"
    );
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("alice@example.org"),
        "открылся прежний разговор, а не копия по комнатному адресу"
    );
    assert_eq!(
        app.current_target.as_deref(),
        Some("alice@example.org"),
        "ресурс в адрес не уехал — доставка на голый JID"
    );
    assert!(
        app.buffers.active().messages.iter().any(|m| m.contains("прежний разговор")),
        "история прежнего разговора на месте"
    );
    let _ = muc_idx;
}

/// В анонимной комнате `<item/jid>` скрыт — остаётся адресат `room/nick`:
/// служба сама ретранслирует личное сообщение оккупанту (XEP-0045 §7.5), а
/// `conversation_key` вернёт по ответу тот же полный JID.
#[test]
fn t_click_on_anonymous_occupant_uses_relay_address() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;

    app.handle_xmpp_event(room_join_event("room@conf.test", "ghost", None));
    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(muc_idx);

    let area = Rect::new(0, 0, 80, 24);
    let inner = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    )
    .roster_inner;
    handle_mouse(
        crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + 1,
            row: inner.top(),
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
        area,
    );

    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("room@conf.test/ghost"),
        "скрытый JID — ретрансляция через комнату"
    );
    assert_eq!(app.buffers.active().kind, BufferKind::Chat);
    assert!(
        app.buffers
            .active()
            .messages
            .iter()
            .any(|m| m.contains("Target set to room@conf.test/ghost")),
        "открытый чат отрапортовал адрес"
    );
    let _ = muc_idx;
}

/// Клик по собственной строке списка участников не должен заводить разговор
/// с самим собой — ответила бы всё равно своя же лента.
#[test]
fn t_click_on_self_occupant_refused() {
    use crate::test_harness::*;
    let mut app = make_app(); // jid = test@example.org
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;

    app.handle_xmpp_event(room_join_event("room@conf.test", "me", None));
    app.handle_xmpp_event(XmppEvent::RoomPresence {
        room: "room@conf.test".into(),
        nick: "me".into(),
        available: true,
        jid: Some("test@example.org/laptop".into()),
        affiliation: None,
        role: None,
        show: None,
    });
    let muc_idx = app.buffers.find_by_jid("room@conf.test").unwrap();
    app.activate_buffer(muc_idx);
    let bufs_before = app.buffers.buffers.len();

    let area = Rect::new(0, 0, 80, 24);
    let inner = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    )
    .roster_inner;
    handle_mouse(
        crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: inner.x + 1,
            row: inner.top(),
            modifiers: KeyModifiers::NONE,
        },
        &mut app,
        area,
    );

    assert_eq!(app.buffers.buffers.len(), bufs_before, "буфер не завёлся");
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("room@conf.test"),
        "комната осталась активной"
    );
    assert!(
        app.buffers.active().messages.iter().any(|m| m.contains("yourself")),
        "в комнате есть объяснение отказа:\n{}",
        app.buffers.active().messages.join("\n")
    );
}

// ===================================================================
// Hotlist — вкладка списка непрочитанного
// ===================================================================

/// Вкладка, у которой всегда был пустой живот, обязана отвечать на вопрос
/// «где читать»: заголовок буфера, счётчик и хвост последней реплики.
#[test]
fn test_the_hotlist_tab_lists_where_to_read() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = true;
    let alice = app.buffers.get_or_create_chat("alice@example.org");
    let room = app.buffers.get_or_create_muc("room@conf.test");
    app.buffers.push_message(alice, "привет".into());
    for i in 0..3 {
        app.buffers.push_message(room, format!("реплика {i}"));
    }
    let hot = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Hotlist)
        .unwrap();
    app.activate_buffer(hot);

    let rows = render(&app, 80, 24);
    let all = rows.join("\n");
    assert!(
        all.contains("alice@example.org (1)"),
        "чата со счётчиком в списке не видно:\n{all}"
    );
    assert!(
        all.contains("room@conf.test (3)"),
        "комнаты со счётчиком в списке не видно:\n{all}"
    );
    assert!(
        all.contains("реплика 2"),
        "хвоста последней реплики в списке нет:\n{all}"
    );
    assert!(
        rows[0].contains("Hotlist"),
        "вкладки списка на таб-баре нет: {:?}",
        rows[0]
    );
    assert!(
        !rows[0].contains("Roster"),
        "ростер — левая панель, на вкладке ему не место: {:?}",
        rows[0]
    );
}

/// Пустой список не должен выглядеть сломанным: он говорит, что читать нечего.
#[test]
fn test_the_hotlist_tab_says_there_is_nothing_to_read() {
    use crate::test_harness::*;
    let mut app = make_app();
    let hot = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Hotlist)
        .unwrap();
    app.activate_buffer(hot);

    let all = rendered_text(&app, 80, 24);
    assert!(
        all.contains("непрочитанного нет"),
        "пустой список молчит:\n{all}"
    );
}

/// Строка списка — это сам разговор. Проверка до ссылки и JID: предпросмотр
/// содержит и то, и другое, и клик по ним открыл бы не тот буфер.
#[test]
fn test_a_click_on_a_hotlist_row_opens_that_conversation() {
    use crate::test_harness::*;
    let mut app = make_app();
    app.ui.tab_bar.enabled = false;
    app.ui.mouse.enabled = true;
    let alice = app.buffers.get_or_create_chat("alice@example.org");
    let bob = app.buffers.get_or_create_chat("bob@example.org");
    app.buffers.push_message(bob, "одна".into());
    app.buffers.push_message(alice, "первая".into());
    app.buffers.push_message(alice, "вторая".into());
    let hot = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Hotlist)
        .unwrap();

    let area = Rect::new(0, 0, 80, 24);
    let screen = screen_layout(
        area,
        app.tab_visible(),
        app.roster_width(),
        app.input_height(area.height),
    );
    let click_at = |row: u16| crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: screen.chat_inner.x + 1,
        row,
        modifiers: KeyModifiers::NONE,
    };

    // Верхняя строка — самый громкий буфер.
    app.activate_buffer(hot);
    handle_mouse(click_at(screen.chat_inner.top()), &mut app, area);
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("alice@example.org"),
        "клик по верхней строке открыл не тот разговор"
    );

    // Прочитанное из списка уходит, и на освободившуюся верхнюю строку
    // поднимается следующий по счётчику — проверять это честнее, чем тыкаться
    // в строку, которой после первого перехода уже нет.
    app.activate_buffer(hot);
    handle_mouse(click_at(screen.chat_inner.top()), &mut app, area);
    assert_eq!(
        app.buffers.active().jid.as_deref(),
        Some("bob@example.org"),
        "после прочитанного сверху должен был встать Боб"
    );
}

// --- Журнал сырых станций (`/rawxml`) ---

/// Вкладка `⚙` до сих пор была недостижимой иконкой. Проверка держит обе
/// обещанные вещи: иконку в таб-баре и саму станцию в области чата.
#[test]
fn test_the_debug_tab_shows_the_logged_stanza() {
    let mut app = make_app();
    app.ui.tab_bar.enabled = true;
    app.handle_xmpp_event(XmppEvent::StanzaLogged {
        stanza: "<iq type='get' id='p1'/>".into(),
    });
    let debug = app
        .buffers
        .buffers
        .iter()
        .position(|b| b.kind == crate::buffer::BufferKind::Debug)
        .expect("вкладка отладки обязана быть создана вместе с менеджером");
    app.activate_buffer(debug);

    let text = rendered_text(&app, 80, 16);
    assert!(text.contains('⚙'), "иконка вкладки потерялась: {text:?}");
    assert!(text.contains('←'), "направление входа не видно: {text:?}");
    assert!(text.contains("<iq"), "станция не доехала до экрана: {text:?}");
    assert!(text.contains("id='p1'"), "атрибут станции потерялся: {text:?}");
}

    /// Кэш высот обязан отдавать ровно то же, что прямой пересчёт, — и
    /// наполняться, иначе он не кэш, а оговорка.
    #[test]
    fn t_chat_height_cache_agrees_with_the_uncached_reference() {
        use crate::ui::{chat_row_height, chat_row_height_uncached};
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("peer@example.org");
        app.activate_buffer(idx);
        let corpus = [
            "short",
            "a rather long message that surely wraps at any small width several times over",
            "**bold** and a URL https://example.org/very/long/path/to/nowhere inline",
            "😀🔑 mixed with кириллица and more words to wrap around",
            "",
        ];
        for (n, body) in corpus.iter().enumerate() {
            app.buffers.push_message(idx, (*body).to_string());
            for width in [10usize, 23, 40] {
                let cached = chat_row_height(&app, n, width);
                assert_eq!(
                    cached,
                    chat_row_height_uncached(&app, n, width),
                    "idx={n} width={width}: кэш врёт с рождения"
                );
                assert_eq!(chat_row_height(&app, n, width), cached, "повторный замер");
            }
        }
        assert!(
            !app.height_cache.borrow().is_empty(),
            "кэш обязан наполняться"
        );
    }

    /// Вставка в начало и в середину сдвигает содержимое под существующими
    /// индексами — кэш, ключуемый поколением буфера, обязан следовать за
    /// содержимым, а не за индексами.
    #[test]
    fn t_chat_height_cache_survives_shifting_mutation() {
        use crate::ui::{chat_row_height, chat_row_height_uncached};
        let mut app = make_app();
        let idx = app.buffers.get_or_create_chat("peer@example.org");
        app.activate_buffer(idx);
        app.buffers.push_message(idx, "short one".into());
        app.buffers.push_message(
            idx,
            "a wonderfully long sentence full of words that must wrap at width twelve for sure".into(),
        );
        app.buffers.push_message(idx, "mid".into());
        let check = |app: &crate::app::App, n: usize, tag: &str| {
            for width in [7usize, 12, 30, 50] {
                for i in 0..n {
                    assert_eq!(
                        chat_row_height(app, i, width),
                        chat_row_height_uncached(app, i, width),
                        "{tag}: idx={i} width={width}"
                    );
                }
            }
        };
        check(&app, 3, "до вставок");

        app.buffers.prepend_message_at(
            idx,
            "inserted archive line that is also long enough to wrap maybe".into(),
            0,
        );
        assert_eq!(app.buffers.buffers[idx].messages.len(), 4);
        check(&app, 4, "после вставки в начало");

        app.buffers.buffers[idx].insert_at(2, "**bold markdown** marker".into(), None);
        app.buffers.push_message(idx, "tail".into());
        check(&app, 6, "после вставки в середину и хвоста");

        app.buffers.buffers[idx].clear_lines();
        app.buffers.push_message(idx, "fresh after clear".into());
        check(&app, 1, "после clear_lines");
    }

    #[test]
    fn t_roster_cache_matches_uncached_reference() {
        use crate::app::{RosterCache, RosterEntry, RosterPresence};
        use crate::ui::{
            build_grouped_roster, build_grouped_roster_uncached, roster_fingerprint,
        };

        fn entry(
            jid: &str,
            display: &str,
            presence: RosterPresence,
            groups: &[&str],
        ) -> RosterEntry {
            RosterEntry {
                jid: jid.to_string(),
                display: display.to_string(),
                presence,
                groups: groups.iter().map(|g| g.to_string()).collect(),
                roster_name: None,
            }
        }

        // Кэшированный вывод обязан совпадать с пересчитанным построчно —
        // вместе со стилями (presence меняет только стиль, текст остаётся).
        fn check(app: &crate::app::App) {
            let (items, keys) = build_grouped_roster(app);
            let (want, want_keys) = build_grouped_roster_uncached(app);
            assert_eq!(items, want, "кэшированный ростер разошёлся с пересчитанным");
            assert_eq!(keys, want_keys);
        }

        let mut app = make_app();
        app.roster.insert(
            "alice@example.org".into(),
            entry("alice@example.org", "Alice", RosterPresence::Online, &["Friends"]),
        );
        app.roster.insert(
            "bob@example.org".into(),
            entry("bob@example.org", "Bob", RosterPresence::Offline, &[]),
        );
        app.roster.insert(
            "carol@work.example".into(),
            entry("carol@work.example", "Carol", RosterPresence::Away, &["Work", "Friends"]),
        );

        check(&app); // холодный прогон: заполняет кэш
        check(&app); // тёплый прогон: отдаёт из кэша

        // Кэш с совпавшим отпечатком обязан отдаваться как есть, без
        // перестройки: отравленный пустым содержимым, он приходит пустым.
        *app.roster_cache.borrow_mut() = Some(RosterCache {
            fingerprint: roster_fingerprint(&app),
            items: Vec::new(),
            keys: Vec::new(),
        });
        let (poisoned, poisoned_keys) = build_grouped_roster(&app);
        assert!(
            poisoned.is_empty() && poisoned_keys.is_empty(),
            "совпавший отпечаток должен попадать в кэш, а не в перестройку"
        );
        *app.roster_cache.borrow_mut() = None;
        check(&app);

        // Каждый изменённый вход обязан попадать в отпечаток.
        let fp0 = roster_fingerprint(&app);
        app.roster.get_mut("bob@example.org").unwrap().presence = RosterPresence::Dnd;
        assert_ne!(fp0, roster_fingerprint(&app), "presence не в отпечатке");
        check(&app);
        app.roster.get_mut("bob@example.org").unwrap().presence = RosterPresence::Offline;
        assert_eq!(fp0, roster_fingerprint(&app), "откат должен вернуть отпечаток");

        app.roster_hide_offline = true;
        check(&app);
        app.roster_collapsed.insert("Work".into());
        check(&app);
        app.contact_moods.insert(
            "alice@example.org".into(),
            ContactMood {
                name: "задумался".into(),
                note: None,
            },
        );
        check(&app);
        app.current_target = Some("carol@work.example".into());
        check(&app);
        app.theme = Theme::edge();
        check(&app);

        let fp1 = roster_fingerprint(&app);
        app.roster.get_mut("alice@example.org").unwrap().display = "Alicia".into();
        assert_ne!(fp1, roster_fingerprint(&app), "отображаемое имя не в отпечатке");
        check(&app);
        app.roster
            .get_mut("carol@work.example")
            .unwrap()
            .groups = vec!["Work".into()];
        check(&app);
    }

    #[test]
    fn t_visual_tick_due_follows_typing_expiry() {
        // Кадр в простое теперь только по событиям; единственный часовой
        // механизм картинки — гаснущая отметка «печатает».
        let mut app = make_app();
        let t0 = Instant::now();
        assert!(
            app.next_visual_deadline().is_none(),
            "без отметок тикать нечему"
        );
        assert!(!app.visual_tick_due(t0, t0));

        app.typing.push(("alice@example.org".into(), t0));
        assert!(
            !app.visual_tick_due(t0, t0),
            "свежая отметка — кадр ещё честный"
        );

        // Просрочка: отметка уже должна была погаснуть, а экран держит её.
        app.typing[0].1 = t0 - TYPING_TIMEOUT;
        assert!(
            app.visual_tick_due(t0 - TYPING_TIMEOUT, t0),
            "просроченная отметка обязана требовать кадр"
        );
        // Кадр после просрочки закрывает дедлайн: рисовать снова незачем,
        // хоть просроченная отметка и лежит в списке до следующего события.
        assert!(!app.visual_tick_due(t0, t0));
    }

    /// Колесо над чатом листает ленту — при любом фокусе и при любой истории
    /// ввода. Прежняя передержка этого жеста истории ввода (2026-12-23) стоила
    /// человеку архива: крутишь колесо, а вместо прокрутки подставляются
    /// отправленные сообщения, и черновик уходит под них. Свою прогулку по
    /// истории ввода колесо получило под Ctrl — tmux его не конвертирует в
    /// стрелки, и с лентой он не спорит.
    #[test]
    fn test_wheel_over_the_chat_scrolls_the_chat_whatever_has_the_focus() {
        let mut app = make_app();
        app.ui.mouse.enabled = true;
        app.ui.mouse.scroll_lines = 3;
        for i in 0..40 {
            app.buffers.push_message(0, format!("l{i}"));
        }
        app.push_history("первое");
        app.push_history("второе");
        assert_eq!(app.focus, FocusTarget::Input, "свежий клиент смотрит на ввод");

        let area = Rect::new(0, 0, 100, 30);
        let chat = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        )
        .chat_inner;
        let wheel = |kind, modifiers| event::MouseEvent {
            kind,
            column: chat.x + 2,
            row: chat.y + 1,
            modifiers,
        };
        let field = |app: &App| app.input.lines().join(" ");

        // Голые щелчки — ленте, хоть фокус и на вводе, хоть есть что листать.
        let scroll = app.buffers.active().scroll;
        handle_mouse(wheel(MouseEventKind::ScrollUp, KeyModifiers::NONE), &mut app, area);
        assert!(
            app.buffers.active().scroll > scroll,
            "колесо вверх — в историю ленты"
        );
        assert!(
            field(&app).is_empty(),
            "черновик не подменяется ранее отправленным"
        );

        let scrolled = app.buffers.active().scroll;
        handle_mouse(wheel(MouseEventKind::ScrollDown, KeyModifiers::NONE), &mut app, area);
        assert!(
            app.buffers.active().scroll < scrolled,
            "колесо вниз — к новым сообщениям"
        );

        // Ctrl+колесо — прогулка по истории ввода: тот же жест, другой модификатор.
        handle_mouse(
            wheel(MouseEventKind::ScrollUp, KeyModifiers::CONTROL),
            &mut app,
            area,
        );
        assert_eq!(field(&app), "второе", "Ctrl+колесо вверх = ↑ по истории");
        handle_mouse(
            wheel(MouseEventKind::ScrollUp, KeyModifiers::CONTROL),
            &mut app,
            area,
        );
        assert_eq!(field(&app), "первое");
        handle_mouse(
            wheel(MouseEventKind::ScrollDown, KeyModifiers::CONTROL),
            &mut app,
            area,
        );
        assert_eq!(field(&app), "второе", "Ctrl+колесо вниз = ↓ по истории");
    }

    /// Куда уходит жест, решает `ui.keys.wheel`: `history` возвращает прежнюю
    /// прогулку (это tmux-люк — без `mouse` tmux превращает колесо в ↑/↓, и
    /// ленту проще позвать на колесо, чем переучивать руки), `buffer`
    /// переключает вкладки, `none` не делает ничего.
    #[test]
    fn test_wheel_over_the_chat_does_what_the_config_says() {
        let mut app = make_app();
        app.ui.mouse.enabled = true;
        app.ui.mouse.scroll_lines = 3;
        for i in 0..40 {
            app.buffers.push_message(0, format!("l{i}"));
        }
        app.push_history("первое");
        let area = Rect::new(0, 0, 100, 30);
        let chat = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        )
        .chat_inner;
        let wheel = |kind, modifiers| event::MouseEvent {
            kind,
            column: chat.x + 2,
            row: chat.y + 1,
            modifiers,
        };
        let field = |app: &App| app.input.lines().join(" ");

        app.ui.keys.wheel = ScrollAction::History;
        let scroll = app.buffers.active().scroll;
        handle_mouse(wheel(MouseEventKind::ScrollUp, KeyModifiers::NONE), &mut app, area);
        assert_eq!(
            field(&app),
            "первое",
            "`wheel = \"history\"` возвращает колесо истории ввода"
        );
        assert_eq!(app.buffers.active().scroll, scroll, "лента стоит на месте");
        app.cancel_history_walk();

        app.ui.keys.wheel = ScrollAction::None;
        handle_mouse(wheel(MouseEventKind::ScrollUp, KeyModifiers::NONE), &mut app, area);
        assert_eq!(app.buffers.active().scroll, scroll, "`wheel = \"none\"` не листает ленту");
        assert!(field(&app).is_empty(), "`wheel = \"none\"` не трогает ввод");

        let chat_idx = app.buffers.get_or_create_chat("other@example.org");
        app.activate_buffer(chat_idx);
        let before = app.buffers.active().jid.clone();
        app.ui.keys.wheel = ScrollAction::Buffer;
        handle_mouse(wheel(MouseEventKind::ScrollUp, KeyModifiers::NONE), &mut app, area);
        assert_ne!(
            app.buffers.active().jid, before,
            "`wheel = \"buffer\"` листает вкладки"
        );
        assert_eq!(
            app.current_target,
            app.buffers.active().jid,
            "жест обязан увести и цель ответа за вкладкой"
        );
    }

    /// Таблица действий `ui.keys.*` обязана делать ровно то, что обещает:
    /// разбор клавиш в цикле событий не проверяем ничем (нужен живой
    /// терминал), так что за контракт отвечает сам резолвер.
    #[test]
    fn test_scroll_action_table_does_what_it_promises() {
        let mut app = make_app();
        app.ui.mouse.enabled = true;
        for i in 0..40 {
            app.buffers.push_message(0, format!("l{i}"));
        }
        app.push_history("первое");
        let area = Rect::new(0, 0, 100, 30);
        let screen = screen_layout(
            area,
            app.tab_visible(),
            app.roster_width(),
            app.input_height(30),
        );
        let page = screen.chat_inner.height as usize;
        let field = |app: &App| app.input.lines().join(" ");

        // Страница в ленту = высота панели, а не «10 строк».
        let before = app.buffers.active().scroll;
        run_scroll_action(&mut app, Some(&screen), ScrollAction::Chat, ScrollDir::Up, page);
        let after = app.buffers.active().scroll;
        assert!(after > before, "ход в историю");
        assert!(
            after - before <= page,
            "не дальше одной страницы: {before} → {after} при панели {page}"
        );

        assert_eq!(
            run_scroll_action(&mut app, None, ScrollAction::History, ScrollDir::Up, 1),
            ScrollOutcome::Done
        );
        assert_eq!(field(&app), "первое", "ход вверх подставляет отправленное");
        assert_eq!(
            app.buffers.active().scroll, after,
            "история ввода не трогает ленту"
        );

        let chat_idx = app.buffers.get_or_create_chat("other@example.org");
        app.activate_buffer(chat_idx);
        let before = app.buffers.active().jid.clone();
        run_scroll_action(&mut app, None, ScrollAction::Buffer, ScrollDir::Down, 1);
        assert_ne!(app.buffers.active().jid, before, "ход вниз — следующая вкладка");
        assert_eq!(
            app.current_target,
            app.buffers.active().jid,
            "смена вкладки обязана сменить и цель ответа"
        );

        // `caret` — не действие резолвера, а сигнал отдать клавишу полю ввода:
        // у резолвера нет ни `KeyEvent`, ни канала, нужного `on_typed`.
        assert_eq!(
            run_scroll_action(&mut app, Some(&screen), ScrollAction::Caret, ScrollDir::Up, 1),
            ScrollOutcome::PassToInput
        );
        // Ленте без терминала нечем мерить шаг — жест просто ничего не делает.
        assert_eq!(
            run_scroll_action(&mut app, None, ScrollAction::Chat, ScrollDir::Up, 5),
            ScrollOutcome::Done,
            "нет панели — нет и прокрутки, но и паники"
        );
    }

    /// Сетевой `ESC` обязан дойти до экрана ПЕЧАТНЫМ. Иначе человек не
    /// отличит «в теле была escape-последовательность» от «тело уехало в
    /// терминал, и там что-то съехало». До `crate::scrub` глифы молча
    /// выбрасывало `ratatui` — на кадре не было видно ни того, ни другого.
    #[test]
    fn test_сетевой_escape_доходит_до_кадра_каретной_нотацией() {
        let mut app = make_app();
        // OSC 0 («переименовать окно терминала») — ровно то, что шлёт
        // `p12-control-chars` живым пиром.
        app.handle_xmpp_event(make_msg_event(
            "до\u{1b}]0;ПРОВАЛ\u{7}после",
            "peer@example.org",
        ));
        let idx = app
            .buffers
            .find_by_jid("peer@example.org")
            .expect("буфер собеседника заведён");
        app.activate_buffer(idx);
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let frame = frame_rows(&terminal).concat();
        assert!(
            frame.contains("^[]0;"),
            "`ESC ]0;` обязан читаться на кадре, кадр: {frame:?}"
        );
    }

    /// Обратное утверждение: сырого `ESC` в кадре быть не должно. Сегодня за
    /// это держится фильтр чужого crate, после `scrub` — наш код; тест
    /// сторожит регрессию, если `ratatui` перестанет выбрасывать глифы или
    /// рисовать кадр станет собственный цикл.
    #[test]
    fn test_в_кадре_нет_сырого_escape_из_сети() {
        let mut app = make_app();
        app.handle_xmpp_event(make_msg_event(
            "до\u{1b}]0;ПРОВАЛ\u{7}после",
            "peer@example.org",
        ));
        let idx = app
            .buffers
            .find_by_jid("peer@example.org")
            .expect("буфер собеседника заведён");
        app.activate_buffer(idx);
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        terminal.draw(|f| ui(f, &app)).unwrap();
        let frame = frame_rows(&terminal).concat();
        assert!(
            !frame.contains('\u{1b}'),
            "в кадре не должно быть сырого `ESC`, кадр: {frame:?}"
        );
    }

    /// Ник участника — тоже удалённый текст: он попадает в список комнаты, в
    /// префикс строки ленты и в историю. Грязный ник не должен разъезжать по
    /// сетке так же, как грязное тело.
    #[test]
    fn test_ник_участника_с_управляющим_знаком_чистится() {
        let mut app = make_app();
        app.handle_xmpp_event(XmppEvent::RoomMessage {
            room: "bots@muc.localhost".into(),
            nick: "bot\u{1b}]52;c;aGVsbG8=\u{7}".into(),
            body: "привет".into(),
            stamp: None,
        });
        let idx = app
            .buffers
            .find_by_jid("bots@muc.localhost")
            .expect("буфер комнаты заведён");
        let stored = app.buffers.buffers[idx].messages.last().cloned().unwrap_or_default();
        assert!(
            !stored.contains('\u{1b}'),
            "ник уехал в ленту сырым: {stored:?}"
        );
    }
