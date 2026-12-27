-- Конфиг Prosody для живых симуляций xmpp-tui.
--
-- Локальный изолированный сервер: никаких внешних соединений. Нужен, чтобы
-- гонять клиент по-настоящему (вход в комнату, ростер, MAM, загрузка файлов) —
-- юнит-тестом эти ветки не проверяются, а рабочего аккаунта в тестовой машине
-- нет.
--
-- Запуск:
--   /nix/store/...-prosody-13.x/bin/prosody -c $SIM_ROOT/prosody/prosody.cfg.lua -F
-- Регистрация:
--   .../bin/prosodyctl -c <этот файл> register tester localhost <пароль>
--
-- Корень стенда здесь зашит как /tmp/xmpp-srv, и это не баг: configmanager.lua
-- исполняет файл в окружении, где нет ни `local`, ни методов строк (проверено
-- 2026-12-23 — `local S = os.getenv(...)` даёт «bad argument #2 to 'format'»),
-- так что путь сюда не вынести. Deploys подменяют корень sed'ом (см.
-- README.md «Подъём»): держать данные в tmpfs опасно — 2026-12-23 песочница
-- перезапустилась на нехватке памяти, конфиг, база и история прогона P7
-- исчезли, а серверы доживали на открытых дескрипторах.
--
-- XMPP-порт 5222 отдан plaintext-соединению: клиент идёт с tls = "disabled",
-- сервер ради этого разрешает PLAIN без шифрования. HTTPS-порт 5280 — для
-- mod_http_upload (XEP-0363 требует https), сертификат выдан собственным CA.

pidfile = "/tmp/xmpp-srv/prosody/prosody.pid"
daemonize = false
data_path = "/tmp/xmpp-srv/prosody/data"
plugin_paths = {}

-- Стенд поднят в user namespace без маппинга чужих uid (сменить пользователя
-- не даёт ядро: EINVAL на setresuid), так что root здесь — единственная
-- доступная учётная запись. Сервер слушает только 127.0.0.1.
run_as_root = true

-- Prosody 13 читает ПРАВИЛА из опции `log` (core/loggingmanager.lua:149:
-- config.get("*", "log")), а не устаревший `logging = { console = ...; files = ... }`:
-- старый блок не читался вовсе, и в stdout не попало ни одной debug-строки —
-- молча, без ошибки в конфиге. Форма правила — массив таблиц { to = ...;
-- levels = { min = ... } }. Каталог logs сервер не создаёт, нужен mkdir -p.
-- Консоль оставлена на info: debug на 5222 засоряет stdout.log (его забирает
-- drive.sh), подробный след пишется в debug.log — на него указывают прогоны
-- Prosody через SIM_SERVER_LOG.
log = {
   { to = "console"; levels = { min = "info" } };
   { to = "file"; levels = { min = "info" };
     filename = "/tmp/xmpp-srv/prosody/logs/prosody.log"; timestamps = true };
   { to = "file"; levels = { min = "debug" };
     filename = "/tmp/xmpp-srv/prosody/logs/debug.log"; timestamps = true };
}

admins = { "admin@localhost" }

ssl = {
   certificate = "/tmp/xmpp-srv/tls/fullchain.pem";
   key = "/tmp/xmpp-srv/tls/localhost.key";
}

-- Только локальные адреса: наружу этот сервер не смотрит никогда.
--
-- portmanager.lua (core/portmanager.lua:94-107) берёт адрес из `<service>_interfaces`,
-- а порт — из отдельного `<service>_ports`; строка вида "127.0.0.1:5280"
-- разбирается как ИМЯ интерфейса, поэтому порт оставался дефолтным 5281 и
-- листенер upload не появлялся. Голый HTTP стенду не нужен: пустой список
-- интерфейсов = сервис не активируется (в легаси-форме ["127.0.0.1"] он молча
-- означал «порт по умолчанию», т.е. :80, занятый машинным nginx).
c2s_interfaces = { "127.0.0.1", "::1" }
http_interfaces = {}
-- ::1 обязателен: URL слота строится по имени upload.localhost, а системный
-- резолвер *.localhost отдаёт первым именно ::1 (127.0.0.1 — вторым).
https_interfaces = { "127.0.0.1", "::1" }
https_ports = { 5280 }

-- П.33: proxy65 (XEP-0065) — порты и интерфейсы ГЛОБАЛЬНО, не внутри его
-- Component: portmanager читает `<service>_ports`/`_interfaces` из глобальной
-- области, а в блоке компонента они испаряются молча — лог при старте писал
-- «Activated service 'proxy65' on no ports», а станza activate отвечала
-- item-not-found (проверено живьём 2026-12-27; mod_proxy65.lua:99 о том же
-- предупреждает для легаси proxy65_port). Порт 5100, не канонические 5000:
-- :5000 на этой машине занят чужим сервисом (владелец не виден ss).
-- Интерфейсы — ГОЛЫЕ СТРОКИ, как c2s_interfaces: форма { address = "…" },
-- которую обещают старые мансы, в 13.0.8 падает на старте
-- («concatenate local 'addr' (a table value)», server_epoll.lua:1053).
proxy65_ports = { 5100 }
proxy65_interfaces = { "127.0.0.1" }

-- mod_ibb в поставке нет ни в ядре Prosody, ни в prosody-modules (без
-- обработчика ns ibb сервер отказывает станции сам, через
-- handle_unhandled_stanza — Ш28), поэтому он лежит здесь как компонент
-- стенда по соседству с mk-long-history.py; каталог под plugin_paths
-- разворачивается сюда тем же sed'ом корня, что и весь конфиг. Глобально:
-- внутри VirtualHost Prosody 13 плагин-пути не смотрит.
plugin_paths = { "/tmp/xmpp-srv/prosody/modules" }

VirtualHost "localhost"
   authentication = "internal_hashed"
   c2s_port = 5222
   c2s_require_encryption = false
   allow_unencrypted_plain_auth = true
   storage = { metadata = "internal", archive2 = "internal" }
   -- last_activity, milestones, register_ad-hoc из списка убраны: в nix-билде
   -- Prosody 13.0.8 таких модулей нет, и каждое событие запуска шумело в
   -- «Unable to load module», где тонет настоящая ошибка.
   modules_enabled = {
      "roster"; "saslauth"; "tls"; "dialback"; "carbons"; "smacks";
      "private"; "blocklist"; "vcard4"; "vcard_legacy"; "version"; "uptime";
      "time"; "ping"; "register"; "admin_adhoc";
      -- "disco" здесь не для порядка: без него Prosody не отвечает на disco
      -- вообще, в том числе на disco#items голого JID — обработчики
      -- `iq-get/bare/…disco#items` вешает mod_disco, а mod_pep дописывает к
      -- ним PEP-узлы через событие `account-disco-items`. Без модуля сервер
      -- отвечал `service-unavailable` («Unhandled c2s stanza» в debug.log), и
      -- узел OpenPGP из PEP (XEP-0373 §4) оказывался недостижим: П.31 краснел
      -- по вине конфигурации стенда, а не кода клиента.
      "mam"; "bookmarks"; "pep"; "ibb"; "disco";
      -- S5B-оффер — IQ SET ns bytestreams на bare-JID. В Prosody нет
      -- обработчика этого ns для юзера (mod_proxy65 — компонент, он слушает
      -- только proxy.localhost), и голый оффер получал 503 от самого
      -- stanza_router, не дойдя до пира. mod_s5b_relay.lua — стендовая
      -- подпорка доставки bare→ресурсы; почему она стендовая, а не
      -- «правильный XMPP» — в шапке модуля.
      "s5b_relay";
   }
   Component "muc.localhost" "muc"
      name = "Тестовый MUC"
      storage = "internal"
      restrict_room_creation = false
      modules_enabled = { "muc_mam" }
      muc_log_mam_enabled = true
      -- По умолчанию "1w": mod_muc_mam при дневной уборке удалил бы из архива
      -- всё старше недели, вместе с многолетней историей, которую
      -- mk-long-history.py накрутил вручную. Стенд живёт дольше недели.
      muc_log_expires_after = false

   -- mod_http_upload в этом билете нет: XEP-0363 здесь обслуживает
   -- mod_http_file_share — единственный файл пакета, где встречается
   -- urn:xmpp:http:upload:0. Отдаёт слот нового формата,
   -- <put url><header name="Authorization">Bearer …</header></put>, а значит
   -- проверяет и наш allowlist заголовков: не уйдёт Authorization — будет 403
   -- вместо 201. Файлы — в data_path/http_file_share/<host>.
   Component "upload.localhost" "http_file_share"
      http_file_share_size_limit = 10485760
      http_file_share_expires_after = 60 * 60
      persistence = "internal"

   -- П.33: SOCKS5 bytestreams (XEP-0065). mod_proxy65 — КОМПОНЕНТ, а не
   -- модуль: в modules_enabled его нет, и disco#items домена покажет
   -- proxy.localhost только после объявления Component. Порты и интерфейсы —
   -- в глобальной секции (см. proxy65_ports выше): внутри Component их
   -- portmanager не видит.
   Component "proxy.localhost" "proxy65"
      -- Таймаут неактивной пары: дефолтных 60 с хватает, но сценарий
      -- держит паузы между шагами — возьмём запас.
      proxy65_timeout = 120
      -- Адрес в <streamhost> ответа на IQ-get: по умолчанию — hostname
      -- вхоста («proxy.localhost»), локально резолвится, но грепам
      -- сценария приятнее литеральный 127.0.0.1.
      -- open_access здесь не нужен: activate идёт по XMPP-потоку из c2s
      -- (так же делает slixmpp), а SOCKS-сокет после CONNECT прокси
      -- приостанавливает и с него не читает ничего.
      proxy65_address = "127.0.0.1"
