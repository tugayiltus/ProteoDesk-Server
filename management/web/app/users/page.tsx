"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Console, Pager } from "@/components/console";
import { InviteCode, InviteDialog } from "@/components/invite-dialog";
import { Select } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { AssignedStrategy, StrategyPanel } from "@/components/strategy";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { NEEDED, api, type Needed, type Provider, type Session, type User } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

export default function UsersPage() {
  return <Console page="/users">{(session) => <Accounts session={session} />}</Console>;
}

function Accounts({ session }: { session: Session }) {
  const [page, setPage] = useState(1);
  const [code, setCode] = useState<string>();
  const users = useQuery({ queryKey: ["users", page], queryFn: () => api.users(page) });
  const providers = useQuery({ queryKey: ["providers"], queryFn: api.providers, enabled: session.is_admin });
  const directory = useQuery({ queryKey: ["directory"], queryFn: api.directory, enabled: session.is_admin });
  const elsewhere = [
    ...(providers.data?.items ?? []),
    ...(directory.data?.directory ? [directory.data.directory] : []),
  ];
  const refresh = useRefresh("users");
  const change = useMutation({ mutationFn: (send: () => Promise<unknown>) => send(), onSettled: refresh });
  return (
    <>
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-xl font-semibold">Accounts</h1>
        {canInvite(session) && <InviteDialog session={session} onInvited={refresh} />}
      </div>
      <ErrorMessage error={change.error ?? users.error ?? providers.error ?? directory.error} />
      <InviteCode code={code} onClose={() => setCode(undefined)} />
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>User name</TableHead>
            <TableHead>Display name</TableHead>
            <TableHead>Role</TableHead>
            <TableHead>Status</TableHead>
            <TableHead>Actions</TableHead>
            {session.is_admin && <TableHead>Strategy</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {users.data?.items.map((user) => (
            <TableRow key={user.id}>
              <TableCell className="font-medium">{user.username}</TableCell>
              <TableCell>{user.display_name}</TableCell>
              <TableCell>{user.is_admin ? "Administrator" : "User"}</TableCell>
              <TableCell>
                <Badge variant="outline">{status(user)}</Badge>
              </TableCell>
              <TableCell>
                {user.manageable && (
                  <Actions
                    session={session}
                    user={user}
                    providers={elsewhere}
                    busy={change.isPending}
                    run={(send) => change.mutate(send)}
                    onCode={setCode}
                  />
                )}
              </TableCell>
              {session.is_admin && (
                <TableCell>
                  <StrategyPanel name={user.username}>
                    <AssignedStrategy target={`users/${user.id}`} />
                  </StrategyPanel>
                </TableCell>
              )}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={users} noun="accounts" onPage={setPage} />
      {session.is_admin && <SignInRules />}
    </>
  );
}

function SignInRules() {
  const refresh = useRefresh("sign-in-settings");
  const settings = useQuery({ queryKey: ["sign-in-settings"], queryFn: api.signInSettings });
  const change = useMutation({ mutationFn: api.setSignInSettings, onSettled: refresh });
  return (
    <section aria-labelledby="sign-in-rules" className="grid justify-items-start gap-2">
      <h2 id="sign-in-rules" className="font-semibold">
        Sign-in
      </h2>
      <ErrorMessage error={change.error ?? settings.error} />
      {settings.data && (
        <Select
          label="Accounts that need a second factor"
          value={settings.data.second_factor}
          disabled={change.isPending}
          onChange={(event) => change.mutate(event.target.value as Needed)}
        >
          {Object.entries(NEEDED).map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </Select>
      )}
      <p className="text-sm text-muted-foreground">
        A stricter rule ends the sessions of accounts that signed in without a second factor. They set it up under My
        account.
      </p>
    </section>
  );
}

const canInvite = (session: Session) => session.is_admin || session.rights.includes("manage_members");

function status(user: User) {
  if (user.disabled) {
    return "Disabled";
  }
  return user.invited ? "Invited" : "Active";
}

type ActionsProps = {
  session: Session;
  user: User;
  providers: Pick<Provider, "id" | "name">[];
  busy: boolean;
  run: (send: () => Promise<unknown>) => void;
  onCode: (code: string) => void;
};

function Actions({ session, user, providers, busy, run, onCode }: ActionsProps) {
  const actions = [
    {
      label: user.disabled ? "Enable" : "Disable",
      send: () => api.setDisabled(user.id, !user.disabled),
    },
    user.invited
      ? { label: "New invite code", send: async () => onCode(await api.inviteAgain(user.id)) }
      : { label: "End sessions", send: () => api.endSessions(user.id) },
    ...(session.is_admin && user.second_factor && user.id !== session.id
      ? [{ label: "Reset second factor", send: () => api.resetSecondFactor(user.id) }]
      : []),
    ...(user.external || user.disabled ? [] : providers).map(({ id, name }) => ({
      label: `Invite to ${name}`,
      send: async () => onCode(await api.inviteToProvider(user.id, id)),
    })),
  ];
  return (
    <div className="flex flex-wrap gap-2">
      {actions.map(({ label, send }) => (
        <Button
          key={label}
          variant="outline"
          size="sm"
          disabled={busy}
          aria-label={`${label}: ${user.username}`}
          onClick={() => run(send)}
        >
          {label}
        </Button>
      ))}
    </div>
  );
}
