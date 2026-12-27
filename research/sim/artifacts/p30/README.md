# Артефакты Ш30 — симуляция `/search`

* `before/` — прогон **до** фикса (сценарий ещё проверял `@ник` и `in: myself`).
  Годится как улика только по П.1: `/close` в выдаче не исполняется, а
  набранная команда остаётся в поле чужой вкладки (`pane-03-после-close.txt`).
  Фикстура `p30*` в этом прогоне пропала — её унесла `fresh-history.sh`,
  переложив `history.db` в `history.до-<время>.db`, — поэтому четыре `wait-line:`
  по маркерам там недожданы, а «ничего не найдено» на П.2 верно по чужой причине.
* `after/` — зелёный прогон **после**: `ВЕРДИКТ: шагов=73 недождано=0
  провалено-проверок=0 внешних-шагов-с-ошибкой=0 OK`, строка вердикта — в
  `verdict.txt`.

Как воспроизвести (шляпа `$S = /home/sss/git/.xmpp-srv`, клиент выключен):

```bash
S=/home/sss/git/.xmpp-srv
SIM_ROOT=$S bash research/sim/seed-search.sh          # 7 строк в 3 разговора
SIM_ROOT=$S SIM_CLIENT_ENV="SSL_CERT_FILE=$S/tls/ca.pem RUST_LOG=info" \
  SIM_SERVER_LOG=$S/prosody.out SIM_CLIENT_LOG=$S/run-p30-search/client.log \
  XMPP_TUI_BIN=/tmp/xmpp-tui-target/release/xmpp-tui \
  bash research/sim/drive.sh $S/sim-1.toml $S/run-p30-search \
    research/sim/scenarios/p30-search.txt
```

`fresh-history.sh` между посевом и прогоном не запускать — она заберёт фикстуру.
Пароля в артефактах нет: конфиг стенда берёт его через `password_command`, а
SASL-подобных строк (base64 с NUL внутри) в логах не найдено.
