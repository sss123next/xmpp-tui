# Артефакты П.31 — OpenPGP-шифрование 1-на-1 сквозь живой сервер

* `before/` — прогон **до** фикса (№6, 2026-12-27). Красный по двум причинам,
  обе настоящие:
  1. живой signcrypt-шифротекст от пира не расшифровывался — rPGP **не
     unpackает пакет сжатия сам**: `decrypt` возвращает `Message::Compressed`,
     и читающий обязан вызвать `decompress()`. GnuPG жмёт ZIP по умолчанию,
     поэтому 166 сырых deflate-байт парсились как текст и падали с
     `InvalidData("stream did not contain valid UTF-8")` (в панели —
     «сообщение не расшифровано»);
  2. вердикт PEP-фетча (`🔑 ключей OpenPGP получено — 1`) писался в статус,
     а `wait-line:` смотрит только активную вкладку — «НЕ ДОЖДАЛИСЬ: ключей
     OpenPGP получено» при успешно скачанном ключе.
  Строки вердикта — в `before/verdict.txt`.
* `after/` — зелёный прогон **после** (№8, тот же сценарий и стенд):
  `ВЕРДИКТ: шагов=82 недождано=0 провалено-проверок=0
  внешних-шагов-с-ошибкой=0 OK` (строка — в `after/verdict.txt`). Улики:
  `pane-двусторонний-обмен.txt` — ОТ-ПИРА-СКВОЗЬ-GPG с 🔑 в чате,
  `peer.log` — `SIGSIGN`/`GOODSIG` от gpg при сборке шифротекста,
  `pane-список-ключей.txt` — отпечаток пира в `/ox keys`.

Как воспроизвести (шляпа `$S = /home/sss/git/.xmpp-srv`, клиент выключен):

```bash
S=/home/sss/git/.xmpp-srv
# Prosody 13.0.8 должен стоять заранее (фон, флаг --config=, не -c):
#   exec /nix/store/fxfjbpqdvkvfixm3nfj4gm0jy54z8zs7-prosody-13.0.8/bin/prosody \
#        --config=$S/prosody/prosody.cfg.lua
SIM_ROOT=$S SIM_SERVER_LOG=$S/prosody/logs-sim/prosody.log \
  SIM_CLIENT_ENV=RUST_LOG=debug \
  bash research/sim/drive.sh $S/sim-ox.toml $S/run-p31 \
    research/sim/scenarios/p31-ox-encrypt.txt
```

Кольцевая пира `/tmp/p31-gnupghome` пересоздаётся peer.py при отсутствии;
между П.31 и П.32 её **не** трогать — новый ключ пира сломал бы TOFU-проверку
П.32, что и есть предмет проверки П.32, а не её поломка.

Пароля в артефактах нет: конфиг стенда берёт его через `password_command`,
SASL-подобных строк в логах не найдено; в `client.log` много отладочного шума
rPGP (`subpacket`, `Mpi`, `packet header`) — это разбор открытых пакетов,
бронированных секретных ключей и значений симметричных ключей там нет
(rPGP пишет метку дешифровки, но не сам ключ).
