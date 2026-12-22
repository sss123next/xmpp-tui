# Стенд симуляции

Живые XMPP-серверы для шага «симуляция» из цикла разработки
(см. `docs/PLAN-2026-12-22.md`, раздел «Стенд симуляции и полная матрица
проверок»). Клиент здесь гоняется не против заглушки: настоящий ejabberd как
целевая платформа, Prosody как лёгкий кросс-чек, скриптуемый собеседник на
slixmpp и TLS на собственном УЦ — ровно те условия, что сломали загрузку файла.

## Состав

| Файл | Назначение |
|---|---|
| `mk-tls.sh` | свой УЦ + серверный сертификат с SAN (`upload.localhost` и др.) |
| `ejabberd.yml` | конфиг ejabberd 26.09: c2s `127.0.0.1:5322`, HTTPS `:5380` (`/upload`, `/api`), MAM `default: always`, MUC с `mam: true` |
| `prosody.cfg.lua` | Prosody 13.0.8: c2s `:5222`, `muc.localhost`, `upload.localhost`, MAM, bookmarks, carboncopies, smacks; `run_as_root = true` — неизбежно в песочнице без uid-маппинга |
| `ejabctl.sh` | `ejabberdctl` с каталогами стенда; `start` поднимает демон |
| `prosody-run.sh` | Prosody в foreground (для фонового процесса) |
| `sim-ejabberd.toml`, `sim-prosody.toml` | конфиги клиента под каждый сервер |
| `drive.sh` | прогон клиента в tmux по сценарию, снимки экранов + логи |
| `peer.py` | вторая сторона: сообщения, chat states, receipts, подписки, комната |

## Подъём

```bash
S=/tmp/xmpp-srv; mkdir -p $S/home $S/run $S/gc && chmod 700 $S/home
# серверы в GC-корни: без этого nix съедает содержимое пути между командами
for p in ejabberd prosody; do
  o=$(nix build nixpkgs#$p --no-link --print-out-paths)
  nix-store --realise "$o" --add-root $S/gc/$p --indirect
done
bash research/sim/mk-tls.sh
mkdir -p $S/ejabberd $S/prosody
cp research/sim/ejabberd.yml $S/ejabberd/ && cp research/sim/prosody.cfg.lua $S/prosody/
cp research/sim/sim-ejabberd.toml $S/sim-2.toml && cp research/sim/sim-prosody.toml $S/sim-1.toml
bash research/sim/ejabctl.sh start                      # узел-демон
bash research/sim/prosody-run.sh &                      # в фоновый процесс
for u in tester peer stranger; do bash research/sim/ejabctl.sh register $u localhost секрет123; done
```

Порты выбраны невостребованными (5322/5380 вместо 5222/5280), чтобы стенд не
конфликтовал с чужой Prosody на машине; оба сервера слушают только loopback, а
отсутствие обязательного STARTTLS безопасно ровно по этой же причине.

Учётки: `tester` (клиент), `peer`, `stranger` (пирует slixmpp), пароль
`секрет123`. Комнаты: `bots@conference.localhost` (ejabberd),
`nicktest@muc.localhost` (Prosody).

## Прогон

```bash
nix develop --command bash -c "CARGO_TARGET_DIR=/tmp/xmpp-tui-target cargo build --bins --offline"
cat > /tmp/scenario.txt <<'SC'
cmd:/rawxml on
pause:2
cmd:/join bots@conference.localhost
pause:5
cap:после-join
say:peer@localhost привет из сокета
pause:2
key:привет из TUI
pause:3
cap:после-сообщений
SC
XMPP_TUI_BIN=/tmp/xmpp-tui-target/debug/xmpp-tui \
  bash research/sim/drive.sh /tmp/xmpp-srv/sim-2.toml /tmp/xmpp-srv/run /tmp/scenario.txt
```

Артефакты: `pane-*.txt` (снимки терминала), `client.log` (tracing-лог клиента),
`server.log` (хвост журнала ejabberd, `loglevel: 4`).

Собеседник:

```bash
nix-shell -p python313Packages.slixmpp --command \
  "python research/sim/peer.py --jid peer@localhost --port 5322 \
     --mode message --to tester@localhost --text 'привет от пира'"
```

## Ограничения стенда

* `tcpdump` недоступен (в пользовательском namespace нет `CAP_NET_RAW`) —
  сырые станзы берутся из клиента (`/rawxml on`) и из логов серверов.
* D-Bus и X11/Wayland нет: уведомления и буфер обмена проверяются только в
  ветке деградации.
* OMEMO (XEP-0384) в клиенте реализован лишь как слой хранения ключей и в
  сессию не подключён, так что сквозное шифрование здесь не проверить.
