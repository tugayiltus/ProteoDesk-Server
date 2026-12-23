"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Delete, Pager, Panel } from "@/components/console";
import { Check, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ACTIONS, api, type Action, type ControlRole } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const ALL = Object.keys(ACTIONS) as Action[];

export default function ControlRolesPage() {
  return <Console page="/control-roles">{() => <ControlRoles />}</Console>;
}

function summary({ forbidden }: ControlRole): string {
  const allowed = ALL.filter((action) => !forbidden.includes(action));
  if (forbidden.length === 0) {
    return "Everything the device allows";
  }
  return allowed.map((action) => ACTIONS[action]).join(", ") || "Only watch";
}

function ControlRoles() {
  const refresh = useRefresh("control-roles", "device-groups");
  const [page, setPage] = useState(1);
  const roles = useQuery({ queryKey: ["control-roles", page], queryFn: () => api.controlRoles(page) });
  return (
    <>
      <h1 className="text-xl font-semibold">Control roles</h1>
      <p className="text-sm text-muted-foreground">
        A role says what the members of a user group may do on the devices of a device group. Choose it on the page
        Device groups. Owners have no role and no restrictions.
      </p>
      <TextForm label="New role name" action="Add role" send={api.createControlRole} onSent={refresh} />
      <ErrorMessage error={roles.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Allowed</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {roles.data?.items.map((role) => (
            <TableRow key={role.id}>
              <TableCell className="font-medium">{role.name}</TableCell>
              <TableCell className="whitespace-normal">{summary(role)}</TableCell>
              <TableCell>
                <Panel
                  title={role.name}
                  description="A device can forbid more than its role, but a role cannot allow what the device forbids."
                  trigger={
                    <Button variant="outline" size="sm" aria-label={`Open: ${role.name}`}>
                      Open
                    </Button>
                  }
                >
                  <RoleDetails role={role} />
                </Panel>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={roles} noun="roles" onPage={setPage} />
    </>
  );
}

function RoleDetails({ role }: { role: ControlRole }) {
  const refresh = useRefresh("control-roles", "device-groups");
  const change = useMutation({
    mutationFn: (forbidden: Action[]) => api.changeControlRole(role.id, { name: role.name, forbidden }),
    onSettled: refresh,
  });
  return (
    <>
      <TextForm
        label="Role name"
        action="Rename"
        initial={role.name}
        send={(name) => api.changeControlRole(role.id, { name, forbidden: role.forbidden })}
        onSent={refresh}
      />
      <fieldset className="grid gap-2 rounded-md border p-3 sm:grid-cols-2">
        <legend className="px-1 text-sm font-medium">Allowed on the device</legend>
        {ALL.map((action) => (
          <Check
            key={action}
            label={ACTIONS[action]}
            checked={!role.forbidden.includes(action)}
            disabled={change.isPending}
            onChange={(allowed) =>
              change.mutate(ALL.filter((other) => (other === action ? !allowed : role.forbidden.includes(other))))
            }
          />
        ))}
      </fieldset>
      <p className="text-sm text-muted-foreground">A change applies to new connections.</p>
      <ErrorMessage error={change.error} />
      <Delete
        noun="role"
        name={role.name}
        effect="A role that a device group uses cannot be deleted."
        send={async () => {
          await api.deleteControlRole(role.id);
          await refresh();
        }}
      />
    </>
  );
}
