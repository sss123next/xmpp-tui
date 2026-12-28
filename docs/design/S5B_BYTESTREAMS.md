> Язык:**русский** | [简体中文](S5B_BYTESTREAMS.zh-CN.md)

# SOCKS5 Bytestreams (XEP-0065) в `/ft` — план интеграции

Статус: реализовано и проверено живыми прогонами — П.33 на Prosody
(`p33-s5b-full`) и на ejabberd (`p33-s5b-ejabberd`), оба ВЕРДИКТ OK; итоги
и уроки — §6–7 ниже. Референсы: `research/xeps/xep-0065.xml`
(1.8.2, Stable), `research/xeps/xep-0260.xml` (1.0.3, Stable — для сводки
ниже), slixmpp 1.17 `plugins/xep_0065/proxy.py` (эталон interop, читан исходник).

## 1. Что такое «прокси на сервере»

`mod_proxy65` (Prosody) / `mod_s5b_proxy` (ejabberd) — встроенный в сервер
SOCKS5-компонент (`proxy.<domain>`, Prosody: TCP 5000, UDP 5010). XEP-0260 —
это Jingle-транспорт (XEP-0166+0234+0260), нам не нужен: Jingle-стека нет.
Берём чистый XEP-0065 поверх уже готового приёма файлов (`/ft ibb`).

## 2. Протокол (строго по XEP + проверено об живую конфигурацию)

### 2.1 Обнаружение прокси (цепочка, как slixmpp)

1. `disco#items` на домен → список сервисов (у Prosody items **без** аттрибута
   `features` — фильтровать по feature нельзя).
2. `disco#info` каждого кандидата (потолок 10) → ищем identity
   `category='proxy', type='bytestreams'` (+ feature `.../bytestreams`).
3. IQ-get `<query xmlns='http://jabber.org/protocol/bytestreams'/>` на JID
   прокси → ответ `<streamhost jid host port/>` — **сетевой адрес приходит
   только здесь**, не в disco (slixmpp `get_network_address`).

### 2.2 DST.ADDR

`SHA1hex(SID + RequesterJID + TargetJID)` — полный JID с ресурсом, каким
видит его сервер (XMPP-строка; для наших симов всё lowercase; Prosody
нормализует сам). Векторы в тестах:
- sha1("abc") = a9993e364706816aba3e25717850c26c9cd0d89d
- sha1("sid1requester@example.com/foo" + "target@example.org/bar") =
  416781edf1ae50bad01cb8509ba35b43952bc345 (§7 MUC-пример, та же функция).

### 2.3 Отправка (мы Requester)

1. `/ft s5b <file> [@jid]`: файл читает соединение (read_capped, лимит как у
   IBB), прокси берём из кэша (или `/ft s5b-proxy` override).
2. IQ-set пиру: `<query xmlns sid='s5b-N-...'><streamhost jid='proxy.localhost'
   host='127.0.0.1' port='5000'/></query>` (без `mode` — tcp дефолт; slixmpp
   mode не шлёт).
3. IQ-result **приходит только после того, как пир установил SOCKS-соединение**
   (slixmpp ждёт коннект до ответа). В ответе `<streamhost-used jid/>`.
4. SOCKS5 к host:port: greeting `05 01 00` → ожидаем `05 00`; CONNECT
   `05 01 00 03 28 <40 ASCII hex-символов SHA1> 00 00` (0x28=40: FQDN =
   hex-представление хеша, НЕ 20 сырых байт; slixmpp:
   `digest.hexdigest().encode()`) → ожидаем `05 00 ...` (ATYP=BND.PORT:
   05 00 00 03 <len FQDN> <port>; прокси ОБЯЗАН вернуть DST.ADDR/DST.PORT
   клиента — §6.7). DST.PORT=0.
5. По тому же сокету — IQ-set `<query sid><activate>peer-full-jid</activate></query>`
   (НЕ через XMPP-поток!). Ответ IQ-result/ошибка матчится по id **внутри
   сокета** (minidom). Только после этого — поток байт файла; закрытие сокета
   = EOF у пира.

### 2.4 Приём (мы Target)

1. Входящий IQ-set/query/bytestreams (роут в handle_ft_iq до прочих веток).
2. Фильтр: приём **выключен по умолчанию** (как IBB): `FT_S5B_ACCEPT=1|to|jids`
   — иначе отклон `<error type='modify'><not-acceptable/></error>`.
3. Хеш `sha1(sid + iq.from + iq.to)`, коннект+CONNECT к каждому streamhost
   (первый успешный) **до** ответа; затем IQ-result `<query sid><streamhost-used
   jid/></query>`.
4. Активацию делает Requester через сокет — нас не касается. После activate
   прокси льёт байты: читаем до EOF, пишем в `$FT_S5B_INBOX` (дефолт
   `~/Downloads/s5b/` как IBB-наследник; в симе env), лимит max_file_size.
   Прокси рвёт обе стороны при закрытии одной — EOF = конец приёма.

### 2.5 Ошибки (матрица)

| Место | Что | Действие |
|---|---|---|
| нет прокси | disco ничего не дал | `S5bProxyNotFound`, подсказка `/ft s5b-proxy` |
| прокси-адрес недоступен | TCP/CONNREFUSED | `S5bFailed{step:socks}` (гипотеза обрыва — как upload: не переиспользовать) |
| SOCKS-хендшейк | не `05 00` | `S5bFailed{step:socks-handshake}` |
| activate | IQ-error (`not-authorized`=хеш не совпал, `not-allowed`=один конец, `item-not-found`=from не тот) | `S5bFailed{step:activate, error}` — текст условия из станзы |
| таймауты | коннект 10с, activate 15с, idle 60с (proxy65 `stream_timeout`=30 — сервер быстрее нас, ок) | `S5bFailed{step:timeout}` |

## 3. Места кода (по образцам IBB/upload)

- `src/xep_0065.rs` (новый, чистые функции): `dest_hash`, `socks_greeting`,
  `socks_connect_frame`, `parse_socks_reply`, `build_offer_xml`,
  `build_activate_xml`, `build_result_xml(streamhost_used)`, `error_xml`
  переиспользуется; `is_s5b_service(identity)`, `parse_streamhost_query`,
  `parse_streamhost_used`, `s5b_route` (чистая state-машина: offer-фильтр,
  pending, счётчики), `new_s5b_sid` (`s5b-<n>-<hex8>`).
- `FtState` += `s5b_proxies: HashMap<jid,(host,port)>`, `s5b_proxy:
  Option<(host,port,jid)>` (+ override), `s5b_probe_*`, `s5b_pending`,
  `s5b_active: usize`, `s5b_recv_in_flight: usize`.
- Сокеты: `S5B_SESSIONS: Lazy<Registry<SidKey, SocketHolder>>` (шаблон
  UPLOAD_CONNECTIONS/PEP_REQUESTS). Задача-владелец держит сокет; отмена —
  drop/shutdown (защита от утечки соединений, §8.4.1 — обязаны закрывать).
- `FtEvent` += S5bProxyDiscovered/NotFound/DiscoveryFailed, S5bOfferSent,
  S5bPairing, S5bActivated, S5bSent, S5bFailed{step,error}, S5bRecvStarted,
  S5bRecvComplete.
- Команды: `/ft s5b <file> [@jid]`, `/ft s5b-proxy [<jid>|auto]`,
  `/ft status` += прокси + активные сессии.
- Disco: `probe_s5b_service(iq)` (info-identity) + `probe_s5b_host(iq)`
  (query-ответ) в ft-ветку handle_ft_iq; items-кандидаты без feature-фильтра.
- rAF-слой: в `poll()` вставить шаг S5B-маршрутизации по образцу ft-шага
  (завершённые задачи/сигналы стейт-машины → события).

## 4. Симуляция

Стенд: Prosody **с включённым proxy65** (включено: `proxy65_interfaces={{
address='127.0.0.1'}}`, ACL open — только локальный стенд; порт 5000
LISTEN). peer.py: режим `s5b` (slixmpp xep_0065: accept+приём в файл /
инициация+отправка с sha1-хешем). drive.sh: `raw:<file>` (байтовый дамп
кадра/файла в файл) и `cap:<file> <игла>` (захват pane в файл) — grep-уровень
SHA1, порогов, хвостов, «05 00». Сценарий `p33-ft-s5b.txt`:
1. прокси-обнаружение → streamhost 127.0.0.1:5000 в кадре;
2. TUI→peer: offer (capture: шаблон query/sid/streamhost), кадр SOCKS у
   proxy65 (grep SHA1-хеша SID+отправителя+получателя — считаем ожидаемый
   хеш в сценарии), activate по сокету (grep id='s5bact-N'), файл на диске
   у пира + sha256-совпадение;
3. peer→TUI: peer инициирует, TUI принимает (FT_S5B_ACCEPT=to), inbox-файл
   + sha256, порог лимита (`FT_MAX_FILE_SIZE` — превышение → СБРОШЕН,
   хеш-файл НЕ создан);
4. битый прокси: `/ft s5b-proxy dead:1` → SocksConnectFailed, потом `auto`
   → восстановление; отказ приёмого фильтра (accept=off) → not-acceptable у
   пира; `/ft status` строка S5B;
5. соседство: ibb/upload/OX-трафик в том же прогоне — ни одного ERROR-фрейма,
   ни одного незакрытого S5B-сокета (`ss -tn` до/после).

## 5. Шаги (ритуал на каждый: тест → код → сборка → симуляция где применимо → коммит)

| Шаг | Содержимое | Доказательство |
|---|---|---|
| Ш0 | этот план + фик свотча «0260 = внешний прокси» в FILE_TRANSFER.md | docs-коммит |
| Ш1 | xep_0065.rs: хеш (2 вектора), кадры (частичные буферы, мусор), XML-билдеры/парсеры, s5b_route (offer/pairing/activate/fail/счётчики) | юниты + `cargo test --lib` зелёные |
| Ш2 | сокет-реестр, задачи initiator/responder, activate-ридер, FtEvent+dispatch+poll-вставка, disco-цепочка, команды+status | юниты (route/фильтры) + сборка |
| Ш3 | peer.py s5b + drive.sh raw/cap + p33-ft-s5b на живом proxy65 | прогон ВЕРДИКТ OK |
| Ш4 | полная симуляция всех применений (п.4 все кейсы, p30/p31/p32 регрессии) + README/FILE_TRANSFER/DEVELOPMENT | финальный прогон OK + доки |

Границы доверия: приём выключен по умолчанию; лимит размера общий с IBB;
файлы в отдельный inbox-каталог; сокет-пиры не участвуют в TLS-пиннинге
(локальный прокси, трафик внутри него не шифруется — XEP §8 честно про
отсутствие E2E; оговорка в README обязательна); override прокси валидируется
как адрес (без слэшей/пробелов), JID — через JidRef.

## 6. Итог реализации (Ш0–Ш4)

Реализовано и проверено живым прогоном ( Prosody 13.0.8, `mod_proxy65 :5100`,
`s5b-smoke` + `p33-s5b-full` ВЕРДИКТ OK; юниты 1958): `/ft s5b`,
`/ft s5b-proxy [<jid>|auto]`, disco-поиск прокси, responder с политикой
`FT_S5B_ACCEPT` (по умолчанию — отказ) и inbox `FT_S5B_INBOX`
(`s5b-<sid>.bin`), `/ft status`, кап общий с IBB, `s5b_enabled`.

Что план не предвидел — три урока живого прогона, заносим, чтобы следующий
не искал их заново:

1. **`<activate/>` ходит по XMPP-потоку, а не по SOCKS-сокету.** Формулировка
   XEP §6.7.5 про сокет не реализована никем: Prosody 13 после CONNECT
   приостанавливает сокет и не читает с него ничего; slixmpp шлёт activate
   через `iq.send()`. Мы делаем так же, id `s5bact-<sid>`.
2. **Prosody связывает пару сокетов по ДВУМ кадрам CONNECT на один DST.ADDR**
   (первый он именует `.target`, второй `.initiator`), а `activate` проходит
   только когда второй CONNECT уже на руках. Догнанный-initiator гонка даёт
   честное `not-allowed` «sender was not connected to the proxy» — это не
   отказ, а гонка рукопожатий:activate пересылается каждые 3 с в пределах
   15 с (id не меняется — роут читает префикс, прокси ответы не дедупит).
   Ответ target'а на offer (result) уходит ПОСЛЕ его SOCKS-рукопожатия.
3. **Ответ на чужой offer обязан нести `to`**: клиентский result без адреса
   Prosody никуда не доставляет — ищет под него исходящий запрос, не находит
   и молча роняет станцию.

Стендовый long-tail: `mod_proxy65` — компонент, офферы же приходят на
bare-JID юзера, а обработчика ns bytestreams у юзера нет — на стенде
офферы разводит `research/sim/mod_s5b_relay.lua` (боевые клиенты адресуют
ресурс, поэтому в продакшене такой модуль не нужен).

Граница доверия (повторяем, она в README): трафик S5B **не шифрован
end-to-end** — прокси-компонент ретранслирует байты и может их прочесть;
TLS бережёт прыжок до сервера, а не сквозь него. Для секретных файлов —
шифрование самим файлом (gpg/age), а не транспортом.

## 7. Второй сервер — ejabberd 26.09 (`p33-s5b-ejabberd`, ВЕРДИКТ OK)

Повтор полного П.33 против ejabberd вскрыл различие серверов, которое
prosody-прогон спрятал бы навсегда:

1. **ejabberd не роутит bare-IQ на сессии юзера.** `ejabberd_sm` станции
   `type=set|get` на голый JID отдаёт в `gen_iq_handler`; тот ищет обработчика
   по namespace в ETS, не находит (`bytestreams`, `jabber:x:ibb` — не его) и
   отвечает `service-unavailable` «No module is handling this query». Оффер и
   `<open/>` до пира не доходят **вовсе**. Prosody вещает bare на все ресурсы —
   поэтому оригинальный П.33 с голыми адресами проходил. Лечится на клиенте,
   и правильно делает: `App::transfer_target` уточняет голый JID до самого
   свежего живого ресурса из кэша presence (полный адресат не трогает, без
   известных ресурсов оставляет голый). XEP-0065 §2.3 так и задуман — живой
   адресат всегда полный.
2. **DST.ADDR сходится только при одном написании JID'ов.** Сервер подписывает
   исходящую станцию полным JID'ом сессии; хеш §6.7 все трое считают от
   серверной пометки — `from=tester@localhost/sim`, `to=.../s5b`, и hash-игла
   прогона это проверяет по настоящему SOCKS-кадру.
3. **Стендовое:** `mod_proxy65` 26.09 — инлайн опции модуля (`host/name/ip/
   port/access`), отдельного request_handlers-блока нет; в `disco#items`
   домена `proxy.localhost` не перечисляется — стендовый сырой пир фолбэчится
   на канонический `proxy.<domain>` (клиент свой disco-путь проходит и так).
   Ресурс клиента запинен в `sim-ejabberd.toml` (`resource = "sim"`): пир
   обязан знать цель оффера заранее, а без пина ресурс выдал бы сервер.

Тот же прогон заодно подтвердил серверную независимость соседей: IBB через
полный адресат, HTTP Upload (П.3 на ejabberd: сырое имя в `create_slot`,
PUT 201 на CA стенда) и OX/PEP (П.34) живут на ejabberd без клиентских
изменений — кроме резолвера из п.1, который полезна и на Prosody.
