"use client";

import { ConnectionPanel } from "@/components/connection";
import { Console } from "@/components/console";
import { Log } from "@/components/log";
import { Badge } from "@/components/ui/badge";
import { TableCell, TableRow } from "@/components/ui/table";
import { api, type Connection, type Session } from "@/lib/api";
import { localTime } from "@/lib/utils";

const STATES: Record<Connection["state"], string> = {
  refused: "Refused",
  allowed: "Allowed, not reported",
  reached: "Reached the device",
  not_authorized: "Not accepted by the device",
  started: "Started",
  ended: "Ended",
};
const REASONS: Record<Connection["reason"], string> = {
  owner: "Owner",
  role: "Control role",
  signed_out: "Not signed in",
  unknown_device: "Unknown device",
  device_disabled: "Device disabled",
  role_forbids: "Forbidden by the control role",
  no_grant: "No control role",
};
const TYPES: Record<NonNullable<Connection["connection_type"]>, string> = {
  desktop: "Desktop",
  file_transfer: "Files",
  port_forward: "Tunnel",
  rdp: "RDP",
  camera: "Camera",
  terminal: "Terminal",
};

export default function ConnectionsPage() {
  return <Console page="/connections">{(session) => <Connections session={session} />}</Console>;
}

function Connections({ session }: { session: Session }) {
  return (
    <Log
      name="connections"
      title="Connections"
      about="The server decides who may connect. The device reports the start and the end. An end is missing when the device could not report it."
      columns={["Time", "Account", "Device", "Address", "Type", "Status", "Reason", "Started", "Ended", "Notes"]}
      read={api.connections}
      isWaiting={({ disconnect }) => disconnect === "waiting"}
    >
      {(connection) => (
        <TableRow key={connection.id}>
          <TableCell>{localTime(connection.decided_at)}</TableCell>
          <TableCell>{connection.user ?? "None"}</TableCell>
          <TableCell className="font-medium">{connection.device}</TableCell>
          <TableCell>{connection.address}</TableCell>
          <TableCell>{connection.connection_type ? TYPES[connection.connection_type] : "Relay"}</TableCell>
          <TableCell>
            <Badge variant="outline">{STATES[connection.state]}</Badge>
          </TableCell>
          <TableCell>
            {REASONS[connection.reason]}
            {connection.roles.length > 0 && `: ${connection.roles.join(", ")}`}
          </TableCell>
          <TableCell>{connection.started_at && localTime(connection.started_at)}</TableCell>
          <TableCell>{connection.ended_at && localTime(connection.ended_at)}</TableCell>
          <TableCell>
            {connection.notes.length > 0 && `${connection.notes.length} `}
            <ConnectionPanel connection={connection} username={session.username} mayDisconnect={session.is_admin} />
          </TableCell>
        </TableRow>
      )}
    </Log>
  );
}
