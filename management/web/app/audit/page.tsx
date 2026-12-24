"use client";

import { useQuery } from "@tanstack/react-query";

import { Console } from "@/components/console";
import { TextForm } from "@/components/form";
import { Log } from "@/components/log";
import { ErrorMessage } from "@/components/message";
import { TableCell, TableRow } from "@/components/ui/table";
import { api } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

export default function AuditPage() {
  return (
    <Console page="/audit">
      {() => (
        <>
          <Log
            name="audit"
            title="Administration log"
            about="Every change by an administrator. These records are never deleted."
            filter="Target"
            columns={["Time", "Account", "Action", "Target", "Changes"]}
            read={api.audit}
          >
            {(event) => (
              <TableRow key={event.id}>
                <TableCell>{localTime(event.at)}</TableCell>
                <TableCell>{event.actor}</TableCell>
                <TableCell>{event.action}</TableCell>
                <TableCell className="font-medium">{event.target}</TableCell>
                <TableCell className="break-all whitespace-normal">{JSON.stringify(event.changes)}</TableCell>
              </TableRow>
            )}
          </Log>
          <Retention />
        </>
      )}
    </Console>
  );
}

function Retention() {
  const refresh = useRefresh("retention", "audit");
  const retention = useQuery({ queryKey: ["retention"], queryFn: api.retention });
  return (
    <section aria-labelledby="retention" className="grid gap-2">
      <h2 id="retention" className="font-semibold">
        Retention
      </h2>
      <ErrorMessage error={retention.error} />
      <p role="status" className="text-sm">
        {retention.data && `Connections, file transfers and alarms are deleted after ${retention.data.days} days.`}
      </p>
      <p className="text-sm text-muted-foreground">
        A shorter time deletes older records within an hour. They cannot be brought back.
      </p>
      <TextForm label="Days, from 7 to 3650" action="Set days" send={api.setRetention} onSent={refresh} />
    </section>
  );
}
