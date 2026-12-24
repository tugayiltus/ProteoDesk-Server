"use client";

import { Console } from "@/components/console";
import { Log } from "@/components/log";
import { TableCell, TableRow } from "@/components/ui/table";
import { api, type FileEvent } from "@/lib/api";
import { localTime } from "@/lib/utils";

const DIRECTIONS: Record<FileEvent["direction"], string> = {
  from_device: "From the device",
  to_device: "To the device",
};

const size = (bytes: number) => `${bytes.toLocaleString()} bytes`;

export default function FilesPage() {
  return <Console page="/files">{() => <Files />}</Console>;
}

function Files() {
  return (
    <Log
      name="files"
      title="File transfers"
      about="The device reports a transfer when it starts, not how it ends. A transfer that was still running when its connection ended is incomplete. File contents are never collected."
      columns={["Time", "Account", "Device", "Direction", "Path", "Files", "Connection ended"]}
      read={api.files}
    >
      {(event) => (
        <TableRow key={event.id}>
          <TableCell>{localTime(event.at)}</TableCell>
          <TableCell>{event.user}</TableCell>
          <TableCell className="font-medium">{event.device}</TableCell>
          <TableCell>{DIRECTIONS[event.direction]}</TableCell>
          <TableCell className="break-all whitespace-normal">{event.path}</TableCell>
          <TableCell className="break-all whitespace-normal">
            {event.files.map(([name, bytes]) => (name ? `${name} (${size(bytes)})` : size(bytes))).join(", ")}
            {event.file_count > event.files.length && ` and ${event.file_count - event.files.length} more`}
          </TableCell>
          <TableCell>{event.session_ended_at && localTime(event.session_ended_at)}</TableCell>
        </TableRow>
      )}
    </Log>
  );
}
