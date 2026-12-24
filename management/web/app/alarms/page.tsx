"use client";

import { Console } from "@/components/console";
import { Log } from "@/components/log";
import { TableCell, TableRow } from "@/components/ui/table";
import { api, type Alarm } from "@/lib/api";
import { localTime } from "@/lib/utils";

const KINDS: Record<Alarm["kind"], string> = {
  address_not_allowed: "Address not on the allowed list",
  id_not_allowed: "ID not on the allowed list",
  thirty_attempts: "More than 30 wrong passwords",
  six_attempts_in_a_minute: "6 wrong passwords in a minute",
  attempts_from_one_network: "Many wrong passwords from one network",
  terminal_sign_in_attempts: "Many wrong terminal sign-ins",
  parallel_terminal_sign_ins: "Parallel terminal sign-ins",
  outside_the_session: "Request outside of the session",
  unknown: "Unknown",
};

export default function AlarmsPage() {
  return <Console page="/alarms">{() => <Alarms />}</Console>;
}

function Alarms() {
  return (
    <Log
      name="alarms"
      title="Alarms"
      about="Refused access as the device reported it. The same alarm of one device within ten minutes is counted in one record."
      columns={["Latest", "First", "Count", "Device", "Alarm", "Caused by", "Address"]}
      read={api.alarms}
    >
      {(alarm) => (
        <TableRow key={alarm.id}>
          <TableCell>{localTime(alarm.last_at)}</TableCell>
          <TableCell>{localTime(alarm.first_at)}</TableCell>
          <TableCell>{alarm.count}</TableCell>
          <TableCell className="font-medium">{alarm.device}</TableCell>
          <TableCell className="whitespace-normal">
            {KINDS[alarm.kind]}
            {alarm.message && `: ${alarm.message}`}
          </TableCell>
          <TableCell className="break-all whitespace-normal">
            {[alarm.peer_id, alarm.peer_name].filter(Boolean).join(", ")}
          </TableCell>
          <TableCell>{alarm.address}</TableCell>
        </TableRow>
      )}
    </Log>
  );
}
