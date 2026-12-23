#!/run/current-system/sw/bin/bash
# Генерация TLS для стенда: свой УЦ + серверный сертификат.
# Смысл стенда — повторить боевую ситуацию клиента: сертификат НЕ из
# системного набора доверенных корней (см. П.3 в docs/PLAN-2026-12-22.md).
set -eu
S=${SIM_ROOT:-/tmp/xmpp-srv}
D=$S/tls
mkdir -p "$D"
cd "$D"

if [ ! -f ca.key ]; then
  openssl req -x509 -newkey rsa:2048 -sha256 -days 825 -nodes \
    -keyout ca.key -out ca.pem -subj "/CN=xmpp-sim own signing authority"
fi

cat > san.cnf <<'CNF'
[req]
distinguished_name = dn
# Имя секции обязано совпадать с `[v3_req]` ниже: OpenSSL 3.5 на несуществующей
# секции `[v3]` падает («Error checking request extension section v3») и
# сертификат не выпускается вовсе — раньше это было предупреждением.
req_extensions     = v3_req
[dn]
[v3_req]
subjectAltName = @alt
[alt]
DNS.1 = localhost
DNS.2 = mock.local
DNS.3 = xmpp-sim
DNS.4 = upload.localhost
IP.1  = 127.0.0.1
IP.2  = ::1
CNF

openssl req -newkey rsa:2048 -nodes -keyout localhost.key -out localhost.csr \
  -subj "/CN=localhost" -config san.cnf
openssl x509 -req -in localhost.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -days 825 -sha256 -extfile san.cnf -extensions v3_req -out localhost.crt
cat localhost.crt ca.pem > fullchain.pem
cat localhost.crt localhost.key > localhost-combined.pem   # формат ejabberd certfiles
rm -f localhost.csr
ls -l "$D"
