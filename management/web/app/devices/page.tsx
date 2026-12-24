"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Pager, Panel } from "@/components/console";
import { DeviceIdPanel } from "@/components/device-ids";
import { TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { StrategyOfDevice, StrategyPanel } from "@/components/strategy";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, type Device, type Session } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

export default function DevicesPage() {
  return <Console page="/devices">{(session) => <Devices session={session} />}</Console>;
}

function Devices({ session }: { session: Session }) {
  const [page, setPage] = useState(1);
  const devices = useQuery({ queryKey: ["devices", page], queryFn: () => api.devices(page) });
  const groups = useQuery({ queryKey: ["device-groups", "all"], queryFn: api.allDeviceGroups });
  const refresh = useRefresh("devices", "device-groups", "device-strategy");
  const assign = useMutation({
    mutationFn: ({ device, group }: { device: string; group: string | null }) => api.assignDevice(device, group),
    onSettled: refresh,
  });
  const disable = useMutation({
    mutationFn: ({ id, disabled }: Device) => api.disableDevice(id, !disabled),
    onSettled: refresh,
  });
  return (
    <>
      <h1 className="text-xl font-semibold">Devices</h1>
      <p className="text-sm text-muted-foreground">
        Clients report these details themselves. They are not proof of a device&apos;s identity.
      </p>
      <ErrorMessage error={assign.error ?? disable.error ?? devices.error ?? groups.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>ID</TableHead>
            <TableHead>Host name</TableHead>
            <TableHead>System</TableHead>
            <TableHead>Owner</TableHead>
            <TableHead>Report</TableHead>
            <TableHead>Enrolled</TableHead>
            <TableHead>Device group</TableHead>
            <TableHead>Connections</TableHead>
            {session.is_admin && <TableHead>Strategy</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {devices.data?.items.map((device) => (
            <TableRow key={device.id}>
              <TableCell className="font-medium">
                <div className="flex items-center gap-2">
                  {device.rustdesk_id}
                  {session.is_admin && <DeviceIdPanel device={device} />}
                </div>
              </TableCell>
              <TableCell>{device.hostname}</TableCell>
              <TableCell>{device.os}</TableCell>
              <TableCell>
                <div className="flex items-center gap-2">
                  {device.owner}
                  {session.is_admin && <ChangeOwner device={device} onChanged={refresh} />}
                </div>
              </TableCell>
              <TableCell>{device.stale ? "Old" : "Recent"}</TableCell>
              <TableCell>{device.enrolled ? "Yes" : "No"}</TableCell>
              <TableCell>
                <select
                  aria-label={`Device group: ${device.rustdesk_id}`}
                  className="h-9 rounded-md border bg-background px-3 text-sm"
                  value={device.device_group?.id ?? ""}
                  disabled={assign.isPending || !groups.data}
                  onChange={(event) => assign.mutate({ device: device.id, group: event.target.value || null })}
                >
                  <option value="">None, owner only</option>
                  {/* The present group may be one that this administrator cannot choose. */}
                  {device.device_group && !groups.data?.some(({ id }) => id === device.device_group?.id) && (
                    <option value={device.device_group.id}>{device.device_group.name}</option>
                  )}
                  {groups.data?.map(({ id, name }) => (
                    <option key={id} value={id}>
                      {name}
                    </option>
                  ))}
                </select>
              </TableCell>
              <TableCell>
                <div className="flex items-center gap-2">
                  {device.disabled ? "Disabled" : "Enabled"}
                  {session.is_admin && (
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={disable.isPending}
                      aria-label={`${device.disabled ? "Enable" : "Disable"}: ${device.rustdesk_id}`}
                      onClick={() => disable.mutate(device)}
                    >
                      {device.disabled ? "Enable" : "Disable"}
                    </Button>
                  )}
                </div>
              </TableCell>
              {session.is_admin && (
                <TableCell>
                  <StrategyPanel name={device.rustdesk_id}>
                    <StrategyOfDevice id={device.id} />
                  </StrategyPanel>
                </TableCell>
              )}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={devices} noun="devices" onPage={setPage} />
    </>
  );
}

function ChangeOwner({ device, onChanged }: { device: Device; onChanged: () => Promise<unknown> }) {
  return (
    <Panel
      title={`Owner of ${device.rustdesk_id}`}
      description={`${device.owner} is the owner now. The owner always sees the device.`}
      trigger={
        <Button variant="outline" size="sm" aria-label={`Change owner: ${device.rustdesk_id}`}>
          Change
        </Button>
      }
    >
      <TextForm
        label="User name of the new owner"
        action="Change owner"
        send={(username) => api.changeOwner(device.id, username)}
        onSent={onChanged}
      />
    </Panel>
  );
}
