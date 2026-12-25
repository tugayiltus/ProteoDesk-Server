#!/usr/bin/env python3
"""A mail server for tests: takes every message over TLS and keeps the last one of each recipient in a file.

Usage: mailbox.py <folder with certificate.pem and key.pem>
Writes the port to <folder>/port when it is ready, and each message to <folder>/<recipient>.
"""

import asyncio
import pathlib
import ssl
import sys
from urllib.parse import quote


async def serve(folder, reader, writer):
    async def answer(line):
        writer.write(line.encode() + b"\r\n")
        await writer.drain()

    recipients = []
    await answer("220 localhost")
    while line := (await reader.readline()).decode().strip():
        command = line.split(" ")[0].upper()
        if command == "EHLO":
            await answer("250-localhost")
            await answer("250 AUTH PLAIN")
        elif command == "AUTH":
            await answer("235 Welcome")
        elif command == "RCPT":
            recipients.append(line[line.index("<") + 1 : line.index(">")])
            await answer("250 OK")
        elif command == "DATA":
            await answer("354 Go on")
            message = await reader.readuntil(b"\r\n.\r\n")
            for recipient in recipients:
                (folder / quote(recipient, safe="@")).write_bytes(message)
            recipients = []
            await answer("250 OK")
        elif command == "QUIT":
            await answer("221 Bye")
            break
        else:
            await answer("250 OK")
    writer.close()


async def main(folder):
    context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    context.load_cert_chain(folder / "certificate.pem", folder / "key.pem")
    server = await asyncio.start_server(lambda *streams: serve(folder, *streams), "127.0.0.1", 0, ssl=context)
    (folder / "port").write_text(str(server.sockets[0].getsockname()[1]))
    await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main(pathlib.Path(sys.argv[1])))
