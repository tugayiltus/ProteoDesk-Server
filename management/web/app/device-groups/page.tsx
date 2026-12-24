"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Delete, Pager, Panel } from "@/components/console";
import { Check, Select, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { AssignedStrategy } from "@/components/strategy";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { AssignedPolicy } from "@/components/update-policy";
import { api, type DeviceGroup, type Session } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

export default function DeviceGroupsPage() {
  return <Console page="/device-groups">{(session) => <DeviceGroups session={session} />}</Console>;
}

function DeviceGroups({ session }: { session: Session }) {
  const refresh = useRefresh("device-groups");
  const [page, setPage] = useState(1);
  const groups = useQuery({ queryKey: ["device-groups", page], queryFn: () => api.deviceGroups(page) });
  return (
    <>
      <h1 className="text-xl font-semibold">Device groups</h1>
      {session.is_admin && (
        <TextForm
          label="New group name"
          action="Add group"
          send={(name) => api.createDeviceGroup(name)}
          onSent={refresh}
        />
      )}
      <ErrorMessage error={groups.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Devices</TableHead>
            <TableHead>Seen by user groups</TableHead>
            {session.is_admin && <TableHead>Actions</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {groups.data?.items.map((group) => (
            <TableRow key={group.id}>
              <TableCell className="font-medium">{group.name}</TableCell>
              <TableCell>{group.devices}</TableCell>
              <TableCell>{group.user_groups.map(({ name }) => name).join(", ") || "None"}</TableCell>
              {session.is_admin && (
                <TableCell>
                  <Panel
                    title={group.name}
                    description="Owners always see their own devices."
                    trigger={
                      <Button variant="outline" size="sm" aria-label={`Open: ${group.name}`}>
                        Open
                      </Button>
                    }
                  >
                    <GroupDetails group={group} />
                  </Panel>
                </TableCell>
              )}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={groups} noun="groups" onPage={setPage} />
    </>
  );
}

function GroupDetails({ group }: { group: DeviceGroup }) {
  const refresh = useRefresh("device-groups");
  const userGroups = useQuery({ queryKey: ["user-groups", "all"], queryFn: api.allUserGroups });
  const roles = useQuery({ queryKey: ["control-roles", "all"], queryFn: api.allControlRoles });
  const connect = useMutation({
    mutationFn: ({ userGroup, role }: { userGroup: string; role: string | null }) =>
      api.setControlRole(group.id, userGroup, role),
    onSettled: refresh,
  });
  const access = useMutation({
    mutationFn: ({ userGroup, allowed }: { userGroup: string; allowed: boolean }) =>
      api.setAccess(group.id, userGroup, allowed),
    onSettled: refresh,
  });
  return (
    <>
      <TextForm
        label="Group name"
        action="Rename"
        initial={group.name}
        send={(name) => api.renameDeviceGroup(group.id, name)}
        onSent={refresh}
      />
      <fieldset className="grid gap-2 rounded-md border p-3">
        <legend className="px-1 text-sm font-medium">User groups that see these devices</legend>
        {userGroups.data?.map(({ id, name }) => (
          <Check
            key={id}
            label={name}
            checked={group.user_groups.some((granted) => granted.id === id)}
            disabled={access.isPending}
            onChange={(allowed) => access.mutate({ userGroup: id, allowed })}
          />
        ))}
        {userGroups.data?.length === 0 && <p className="text-sm">There are no user groups yet.</p>}
      </fieldset>
      {group.user_groups.length > 0 && (
        <fieldset className="grid gap-2 rounded-md border p-3">
          <legend className="px-1 text-sm font-medium">Connections to these devices</legend>
          {group.user_groups.map(({ id, name, control_role }) => (
            <Select
              key={id}
              label={`Control role of ${name}`}
              value={control_role?.id ?? ""}
              disabled={connect.isPending || !roles.data}
              onChange={(event) => connect.mutate({ userGroup: id, role: event.target.value || null })}
            >
              <option value="">None, see only</option>
              {roles.data?.map((role) => (
                <option key={role.id} value={role.id}>
                  {role.name}
                </option>
              ))}
            </Select>
          ))}
        </fieldset>
      )}
      <AssignedStrategy target={`device-groups/${group.id}`} />
      <section aria-labelledby={`${group.id}-updates`} className="grid gap-2">
        <h3 id={`${group.id}-updates`} className="text-sm font-medium">
          Updates
        </h3>
        <AssignedPolicy target={`/device-groups/${group.id}`} />
      </section>
      <ErrorMessage error={access.error ?? connect.error ?? userGroups.error ?? roles.error} />
      <Delete
        noun="group"
        name={group.name}
        effect="The devices are kept. After this only their owners see them."
        send={async () => {
          await api.deleteDeviceGroup(group.id);
          await refresh();
        }}
      />
    </>
  );
}
