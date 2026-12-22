-- Конфиг Prosody для живых симуляций xmpp-tui.
--
-- Локальный изолированный сервер: никаких внешних соединений, данные в
-- /tmp/xmpp-srv. Нужен, чтобы гонять клиент по-настоящему (вход в комнату,
-- ростер, MAM, загрузка файлов) — юнит-тестом эти ветки не проверяются, а
-- рабочего аккаунта в тестовой машине нет.
--
-- Запуск:
--   /nix/store/...-prosody-13.x/bin/prosody -c /tmp/xmpp-srv/prosody/prosody.cfg.lua
-- Регистрация:
--   .../bin/prosodyctl -c <этот файл> register tester localhost <пароль>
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

log = {
   levels = { debug = "/tmp/xmpp-srv/prosody/logs/prosody.log" };
}

admins = { "admin@localhost" }

ssl = {
   certificate = "/tmp/xmpp-srv/tls/fullchain.pem";
   key = "/tmp/xmpp-srv/tls/localhost.key";
}

-- Только локальные адреса: наружу этот сервер не смотрит никогда.
c2s_interfaces = { "127.0.0.1", "::1" }
http_interfaces = { "127.0.0.1" }
https_interfaces = { ["127.0.0.1"] = 5280 }

VirtualHost "localhost"
   authentication = "internal_hashed"
   c2s_port = 5222
   c2s_require_encryption = false
   allow_unencrypted_plain_auth = true
   storage = { metadata = "internal", archive2 = "internal" }
   modules_enabled = {
      "roster"; "saslauth"; "tls"; "dialback"; "carbons"; "smacks";
      "private"; "blocklist"; "vcard4"; "vcard_legacy"; "version"; "uptime";
      "time"; "ping"; "register"; "register_ad-hoc"; "admin_adhoc";
      "mam"; "bookmarks"; "pep"; "last_activity"; "milestones";
   }
   Component "muc.localhost" "muc"
      name = "Тестовый MUC"
      storage = "internal"
      restrict_room_creation = false
      modules_enabled = { "muc_meeting_id", "muc_mam" }
      muc_log_mam_enabled = true
      Component "upload.localhost" "http_upload"
         http_upload_path = "/tmp/xmpp-srv/prosody/upload"
         http_upload_file_size_limit = 10485760
         http_upload_url_base = "https://127.0.0.1:5280"
         persistence = "internal"
