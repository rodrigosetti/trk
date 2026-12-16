"""A byte ledger and a two-screen redraw. No command interpreter."""
import os
from pathlib import Path
import select
import tty
import time


tty.setraw(0)
pid = os.getpid()
received = bytearray()


def emit(text):
    data = text.encode()
    with open('sent', 'ab') as log:
        log.write(data)
    os.write(1, data)


if Path('long-history').exists():
    for start in range(0, 32768, 256):
        emit(''.join(f'older {i:04} {"x" * 48}\r\n' for i in range(start, start + 256)))
for i in range(46):
    emit(f'history {i:02}\r\n')
emit(f'\033[?2004h\033[38;2;255;112;64mBEFORE\033[0m pid={pid}\r\n'
     '\033[48;2;16;100;130mready\033[0m > ')
Path('ready').touch()

while True:
    if Path('query').exists():
        Path('query').unlink()
        emit('\r\nDEVICE QUERY\033[6n')
    if Path('burst').exists() and not Path('finished').exists():
        for i in range(12):
            emit(f'\r\nBURST {i:02} pid={pid}')
            time.sleep(0.07)
        Path('finished').touch()
    if Path('away').exists() and not Path('written').exists():
        for i in range(5):
            emit(f'\r\nAWAY {i} pid={pid}')
        Path('written').touch()
    if not select.select([0], [], [], 0.05)[0]:
        continue
    data = os.read(0, 256)
    if not data:
        break
    received.extend(data)
    Path('received').write_bytes(received)
    if data == b'f':
        emit('\033[?1049h\033[2J\033[H\033[38;2;255;112;64mFULL SCREEN\033[0m'
             '\033[6;9Hredraw\033[9;17Hcursor: ')
    else:
        if data == b'g':
            emit('\033[?1049l')
        if data == b'a':
            for i in range(5):
                emit(f'\r\nLIVE {i}')
        if data == b's':
            emit('\r\n\033[1;3;4;31mstyled\033[0m 界e\u0301 <b>literal</b>\033[6 q')
        size = os.get_terminal_size()
        emit(f'\r\n{size.columns}x{size.lines} RX {len(received)} {received.hex()}')
