"use client";

import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Pager } from "@/components/console";
import { ErrorMessage } from "@/components/message";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, type Connection } from "@/lib/api";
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
  return <Console page="/connections">{() => <Connections />}</Console>;
}

function Connections() {
  const [page, setPage] = useState(1);
  const connections = useQuery({ queryKey: ["connections", page], queryFn: () => api.connections(page) });
  return (
    <>
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-xl font-semibold">Connections</h1>
        <Button variant="outline" disabled={connections.isFetching} onClick={() => connections.refetch()}>
          Refresh
        </Button>
      </div>
      <p className="text-sm text-muted-foreground">
        The server decides who may connect. The device reports the start and the end. An end is missing when the device
        could not report it.
      </p>
      <ErrorMessage error={connections.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Time</TableHead>
            <TableHead>Account</TableHead>
            <TableHead>Device</TableHead>
            <TableHead>Address</TableHead>
            <TableHead>Type</TableHead>
            <TableHead>Status</TableHead>
            <TableHead>Reason</TableHead>
            <TableHead>Started</TableHead>
            <TableHead>Ended</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {connections.data?.items.map((connection) => (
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
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={connections} noun="connections" onPage={setPage} />
    </>
  );
}
