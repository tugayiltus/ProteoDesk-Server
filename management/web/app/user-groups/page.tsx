"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Delete, Pager, Panel } from "@/components/console";
import { Check, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { RIGHTS, api, type Right, type RightsHolder, type Session, type UserGroup } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const ALL_RIGHTS = Object.entries(RIGHTS) as [Right, string][];

export default function UserGroupsPage() {
  return <Console page="/user-groups">{(session) => <UserGroups session={session} />}</Console>;
}

function UserGroups({ session }: { session: Session }) {
  const refresh = useRefresh("user-groups");
  const [page, setPage] = useState(1);
  const groups = useQuery({ queryKey: ["user-groups", page], queryFn: () => api.userGroups(page) });
  return (
    <>
      <h1 className="text-xl font-semibold">User groups</h1>
      {session.is_admin && (
        <TextForm
          label="New group name"
          action="Add group"
          send={(name) => api.createUserGroup(name)}
          onSent={refresh}
        />
      )}
      <ErrorMessage error={groups.error} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Members</TableHead>
            <TableHead>Members see each other</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {groups.data?.items.map((group) => (
            <TableRow key={group.id}>
              <TableCell className="font-medium">{group.name}</TableCell>
              <TableCell>{group.members}</TableCell>
              <TableCell>{group.members_visible ? "Yes" : "No"}</TableCell>
              <TableCell>
                <Panel
                  title={group.name}
                  description="Members see the devices of the device groups that this group may use."
                  trigger={
                    <Button variant="outline" size="sm" aria-label={`Open: ${group.name}`}>
                      Open
                    </Button>
                  }
                >
                  <GroupDetails group={group} global={session.is_admin} />
                </Panel>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={groups} noun="groups" onPage={setPage} />
    </>
  );
}

function GroupDetails({ group, global }: { group: UserGroup; global: boolean }) {
  const refresh = useRefresh("user-groups");
  const visibility = useMutation({
    mutationFn: (visible: boolean) => api.changeUserGroup(group.id, { members_visible: visible }),
    onSettled: refresh,
  });
  if (!global) {
    return <Members group={group} global={false} />;
  }
  return (
    <>
      <TextForm
        label="Group name"
        action="Rename"
        initial={group.name}
        send={(name) => api.changeUserGroup(group.id, { name })}
        onSent={refresh}
      />
      <Check
        label="Members see each other in the client"
        checked={group.members_visible}
        disabled={visibility.isPending}
        onChange={(visible) => visibility.mutate(visible)}
      />
      <ErrorMessage error={visibility.error} />
      <Members group={group} global />
      <Administrators group={group} />
      <Delete
        noun="group"
        name={group.name}
        effect="Members lose the access that comes from this group. Accounts and devices are kept."
        send={async () => {
          await api.deleteUserGroup(group.id);
          await refresh();
        }}
      />
    </>
  );
}

function Members({ group, global }: { group: UserGroup; global: boolean }) {
  const refresh = useRefresh("user-groups");
  const [page, setPage] = useState(1);
  const members = useQuery({
    queryKey: ["user-groups", group.id, "members", page],
    queryFn: () => api.members(group.id, page),
  });
  const remove = useMutation({ mutationFn: (user: string) => api.removeMember(group.id, user), onSettled: refresh });
  return (
    <section aria-labelledby="members" className="grid gap-2">
      <h2 id="members" className="font-semibold">
        Members
      </h2>
      <ErrorMessage error={remove.error ?? members.error} />
      <ul className="grid gap-1 text-sm">
        {members.data?.items.map((user) => (
          <li key={user.id} className="flex items-center justify-between gap-2">
            {user.username}
            {global && (
              <Button
                variant="outline"
                size="sm"
                disabled={remove.isPending}
                aria-label={`Remove from group: ${user.username}`}
                onClick={() => remove.mutate(user.id)}
              >
                Remove
              </Button>
            )}
          </li>
        ))}
      </ul>
      <Pager page={page} list={members} noun="members" onPage={setPage} />
      {global && (
        <TextForm
          label="User name of the new member"
          action="Add member"
          send={(username) => api.addMember(group.id, username)}
          onSent={refresh}
        />
      )}
    </section>
  );
}

function Administrators({ group }: { group: UserGroup }) {
  const refresh = useRefresh("user-groups");
  const holders = useQuery({ queryKey: ["user-groups", group.id, "rights"], queryFn: () => api.rights(group.id) });
  const change = useMutation({
    mutationFn: ({ user, rights }: { user: string; rights: Right[] }) => api.setRights(group.id, user, rights),
    onSettled: refresh,
  });
  const toggle = (holder: RightsHolder, right: Right, allowed: boolean) =>
    change.mutate({
      user: holder.user_id,
      rights: allowed ? [...holder.rights, right] : holder.rights.filter((held) => held !== right),
    });
  return (
    <section aria-labelledby="administrators" className="grid gap-2">
      <h2 id="administrators" className="font-semibold">
        Group administrators
      </h2>
      <p className="text-sm text-muted-foreground">
        They use this console for this group only. An account without any right leaves this list.
      </p>
      <ErrorMessage error={change.error ?? holders.error} />
      {holders.data?.map((holder) => (
        <fieldset key={holder.user_id} className="grid gap-2 rounded-md border p-3">
          <legend className="px-1 text-sm font-medium">{holder.username}</legend>
          {ALL_RIGHTS.map(([right, label]) => (
            <Check
              key={right}
              label={label}
              checked={holder.rights.includes(right)}
              disabled={change.isPending}
              onChange={(allowed) => toggle(holder, right, allowed)}
            />
          ))}
        </fieldset>
      ))}
      <TextForm
        label="User name of the new group administrator"
        action="Add group administrator"
        send={(username) => api.addAdministrator(group.id, username)}
        onSent={refresh}
      />
    </section>
  );
}
