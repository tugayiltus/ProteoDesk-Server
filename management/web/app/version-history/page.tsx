"use client";

import { Console } from "@/components/console";
import { Log } from "@/components/log";
import { TableCell, TableRow } from "@/components/ui/table";
import { api } from "@/lib/api";
import { localTime } from "@/lib/utils";

export default function VersionHistoryPage() {
  return (
    <Console page="/version-history">
      {() => (
        <Log
          name="updates/history"
          title="Version history"
          about="Each change of the client version, as the device reported it. The last 50 changes of a device are kept."
          columns={["Time", "Device", "Version", "Version before"]}
          read={api.versionHistory}
        >
          {(change) => (
            <TableRow key={change.id}>
              <TableCell>{localTime(change.at)}</TableCell>
              <TableCell className="font-medium">{change.device}</TableCell>
              <TableCell>{change.version}</TableCell>
              <TableCell>{change.previous}</TableCell>
            </TableRow>
          )}
        </Log>
      )}
    </Console>
  );
}
