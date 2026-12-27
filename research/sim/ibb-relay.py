"""TCP-свидетель на ноге «клиент ↔ сервер» для распила петли XEP-0047.

Зачем: pcap недоступен (в песочнице нет CAP_NET_RAW), а вопрос Ш28 — где
живут 40 мс на блок: сервер держит байты ответа или клиент не читает сокет.
Разделить эти два можно только наблюдателем НА ПРОВОДЕ. Ретранслятор вставляет
один хоп (клиент → 5299 → 5292) и пишет каждый прочитанный чанк с wall-меткой
и началом полезной нагрузки (теги видно, base64 обрезается).

Стенд обязателен plaintext (tls = "disabled"): внутри TLS реле видит только
записи, и разметка станций пропадает.

Запуск (стенд поднят, пир отвечает):
    python3 $S/ibb-relay.py 5299 5292 > relay.log
"""
import asyncio
import itertools
import os
import socket
import sys
import time

LISTEN_PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 5299
UPSTREAM_PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5292
# TCP_QUICKACK: ответить серверу ACK'ом немедленно, не дожидаясь 40 мс
# отложенного ACK. Флаг в Linux нелипкий — его сбрасывает сам ядро после
# каждого перехода в режим delayed-ACK, поэтому вооружать нужно после каждой
# прочитанной порции. Ровно это и проверяет эксперимент: если 40 мс на блок
# порождает Nagle сервера, ожидающий наш ACK, то с QUICKACK петля сожмётся.
QUICKACK = bool(int(os.environ.get("RELAY_QUICKACK", "0")))
TCP_QUICKACK = 12


def peek(raw):
    text = raw.decode("utf-8", "replace").replace("\r", " ").replace("\n", " ")
    return text[:200]


def log(connection, direction, raw):
    print(f"t={time.time():.6f} c{connection} {direction} len={len(raw)} "
          f"{peek(raw)}", flush=True)


async def pump(connection, direction, src, dst, quickack_sock=None):
    while True:
        raw = await src.read(65536)
        if not raw:
            break
        log(connection, direction, raw)
        if quickack_sock is not None:
            # Вооружаем СРАЗУ после read: ядрошло в режим отложенного ACK,
            # а Nagle сервера ждёт именно этот ACK.
            try:
                quickack_sock.setsockopt(socket.IPPROTO_TCP, TCP_QUICKACK, 1)
            except OSError:
                pass
        dst.write(raw)
        await dst.drain()
    try:
        if dst.can_write_eof():
            dst.write_eof()
    except Exception:
        pass


CONNS = itertools.count(1)


async def handle(client_reader, client_writer):
    conn = next(CONNS)
    peer_addr = client_writer.get_extra_info("peername")
    print(f"t={time.time():.6f} c{conn} CONNECT {peer_addr}", flush=True)
    up_reader, up_writer = await asyncio.open_connection("127.0.0.1",
                                                        UPSTREAM_PORT)
    up_sock = up_writer.get_extra_info("socket")
    try:
        up_sock.set_nodelay(True)
    except Exception:
        pass
    try:
        await asyncio.gather(
            pump(conn, "C2S", client_reader, up_writer),
            pump(conn, "S2C", up_reader, client_writer,
                 up_sock if QUICKACK else None),
        )
    finally:
        up_writer.close()
        client_writer.close()
        print(f"t={time.time():.6f} c{conn} CLOSE", flush=True)


async def main():
    server = await asyncio.start_server(handle, "127.0.0.1", LISTEN_PORT)
    print(f"t={time.time():.6f} RELAY :{LISTEN_PORT} -> :{UPSTREAM_PORT}",
          flush=True)
    async with server:
        await server.serve_forever()


asyncio.run(main())
