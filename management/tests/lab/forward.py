"""Pass connections to one address of this computer on to the same port of 127.0.0.1. Usage: forward.py ADDRESS PORT"""

import asyncio
import sys

ADDRESS, PORT = sys.argv[1], int(sys.argv[2])


async def copy(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except ConnectionError as error:
        print("forward:", error, file=sys.stderr, flush=True)
    finally:
        writer.close()


async def accept(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        onward_reader, onward_writer = await asyncio.open_connection("127.0.0.1", PORT)
    except OSError as error:
        print("forward:", error, file=sys.stderr, flush=True)
        writer.close()
        return
    await asyncio.gather(copy(reader, onward_writer), copy(onward_reader, writer))


async def main() -> None:
    server = await asyncio.start_server(accept, ADDRESS, PORT)
    await server.serve_forever()


asyncio.run(main())
