"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { QRCodeSVG } from "qrcode.react";
import { useState } from "react";

import { Console } from "@/components/console";
import { Field, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { api, type Account } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const QR_SIZE = 200;
/** The quiet zone that the QR standard asks for, in modules. */
const QR_MARGIN = 4;
const KINDS = { console: "Console", client: "Client" } as const;

export default function AccountPage() {
  return <Console page="/account">{() => <MyAccount />}</Console>;
}

function MyAccount() {
  const account = useQuery({ queryKey: ["account"], queryFn: api.account });
  return (
    <>
      <h1 className="text-xl font-semibold">My account</h1>
      <ErrorMessage error={account.error} />
      {account.data && <SecondFactor account={account.data} />}
      <Sessions />
    </>
  );
}

type Wanted = "start" | "codes" | "remove";
const LABELS: Record<Wanted, string> = { start: "Set up", codes: "New recovery codes", remove: "Remove" };

function SecondFactor({ account }: { account: Account }) {
  const [wanted, setWanted] = useState<Wanted>();
  const [secret, setSecret] = useState<{ key: string; uri: string }>();
  const [codes, setCodes] = useState<string[]>();
  const refresh = useRefresh("account", "own-sessions");
  const send: Record<Wanted, (password: string) => Promise<unknown>> = {
    start: async (password) => setSecret(await api.startSecondFactor(password)),
    codes: async (password) => setCodes(await api.replaceRecoveryCodes(password)),
    remove: api.removeSecondFactor,
  };
  const choices: Wanted[] = account.second_factor ? ["codes", "remove"] : ["start"];
  const usable = account.available || account.second_factor;
  return (
    <section aria-labelledby="second-factor" className="grid gap-3">
      <h2 id="second-factor" className="font-semibold">
        Second factor
      </h2>
      <p role="status" className="text-sm">
        {account.second_factor
          ? `The second factor is on. ${account.recovery_codes} recovery codes are left.`
          : "The second factor is off. Only the password protects this account."}
      </p>
      {account.required && !account.second_factor && (
        <p className="text-sm font-medium">This account needs a second factor. Set it up to use the rest.</p>
      )}
      {!usable && (
        <p className="text-sm text-muted-foreground">
          It cannot be set up, because the service has no key for secrets. Ask an administrator.
        </p>
      )}
      {usable && !wanted && !secret && (
        <div className="flex gap-2">
          {choices.map((choice) => (
            <Button key={choice} variant="outline" onClick={() => setWanted(choice)}>
              {LABELS[choice]}
            </Button>
          ))}
        </div>
      )}
      {wanted && (
        <div role="group" aria-label={LABELS[wanted]} className="grid max-w-md gap-3 rounded-md border p-4">
          <p className="text-sm text-muted-foreground">This ends the other sessions of this account.</p>
          <TextForm
            label="Password"
            type="password"
            action="Continue"
            send={send[wanted]}
            onSent={() => {
              setWanted(undefined);
              return refresh();
            }}
          />
          <Button variant="ghost" className="justify-self-start" onClick={() => setWanted(undefined)}>
            Cancel
          </Button>
        </div>
      )}
      {secret && (
        <div role="group" aria-label="Authenticator app" className="grid max-w-md gap-3 rounded-md border p-4">
          <p className="text-sm">Scan the picture with an authenticator app, or type the key into it.</p>
          <QRCodeSVG
            value={secret.uri}
            size={QR_SIZE}
            marginSize={QR_MARGIN}
            title="QR code for the authenticator app"
          />
          <Field label="Key" readOnly value={secret.key} onFocus={(event) => event.target.select()} />
          <TextForm
            label="Code"
            action="Turn on"
            send={async (code) => setCodes(await api.confirmSecondFactor(code))}
            onSent={() => {
              setSecret(undefined);
              return refresh();
            }}
          />
          <Button variant="ghost" className="justify-self-start" onClick={() => setSecret(undefined)}>
            Cancel
          </Button>
        </div>
      )}
      <RecoveryCodes codes={codes} onClose={() => setCodes(undefined)} />
    </section>
  );
}

function RecoveryCodes({ codes, onClose }: { codes: string[] | undefined; onClose: () => void }) {
  return (
    <Dialog open={codes !== undefined} onOpenChange={onClose}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Recovery codes</DialogTitle>
          <DialogDescription>
            Keep these codes in a safe place. They are not shown again. Each one works once in the console, instead of
            the code of the app.
          </DialogDescription>
        </DialogHeader>
        <ul className="grid gap-1 font-mono text-sm">
          {codes?.map((code) => (
            <li key={code}>{code}</li>
          ))}
        </ul>
      </DialogContent>
    </Dialog>
  );
}

function Sessions() {
  const sessions = useQuery({ queryKey: ["own-sessions"], queryFn: api.ownSessions });
  const refresh = useRefresh("own-sessions");
  const end = useMutation({ mutationFn: api.endOwnSession, onSettled: refresh });
  return (
    <section aria-labelledby="sessions" className="grid gap-3">
      <h2 id="sessions" className="font-semibold">
        Sessions
      </h2>
      <ErrorMessage error={end.error ?? sessions.error} />
      <Table aria-labelledby="sessions">
        <TableHeader>
          <TableRow>
            <TableHead>Where</TableHead>
            <TableHead>Signed in</TableHead>
            <TableHead>Ends</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {sessions.data?.map((session) => (
            <TableRow key={session.id}>
              <TableCell>{KINDS[session.kind]}</TableCell>
              <TableCell>{localTime(session.created_at)}</TableCell>
              <TableCell>{localTime(session.expires_at)}</TableCell>
              <TableCell>
                {session.current ? (
                  "This session"
                ) : (
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={end.isPending}
                    aria-label={`End: ${KINDS[session.kind]}, ${localTime(session.created_at)}`}
                    onClick={() => end.mutate(session.id)}
                  >
                    End
                  </Button>
                )}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </section>
  );
}
