"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { QRCodeSVG } from "qrcode.react";
import { useState } from "react";
import { useForm } from "react-hook-form";
import { z } from "zod";

import { Console } from "@/components/console";
import { Field, TextForm, required } from "@/components/form";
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
      {account.data && <EmailCode account={account.data} />}
      <Sessions />
    </>
  );
}

type OwnerFormProps = { provider: string | null; send: (password: string) => Promise<unknown>; onSent: () => unknown };

/** Asks for the password before a change. An account of a provider has none, so its sign-in has to be recent. */
function OwnerForm({ provider, send, onSent }: OwnerFormProps) {
  const { mutate, isPending, error } = useMutation({ mutationFn: () => send(""), onSuccess: onSent });
  if (provider === null) {
    return <TextForm label="Password" type="password" action="Continue" send={send} onSent={onSent} />;
  }
  return (
    <>
      <RefusedChange error={error} provider={provider} />
      <Button variant="outline" className="justify-self-start" disabled={isPending} onClick={() => mutate()}>
        Continue
      </Button>
    </>
  );
}

type RefusedChangeProps = { error: Error | null; provider: string | null };

/** Shows why a change was refused. For an account of a provider, a new sign-in there is the way out. */
function RefusedChange({ error, provider }: RefusedChangeProps) {
  const again = useMutation({ mutationFn: (fresh: string) => api.startWithProvider({ fresh }) });
  return (
    <>
      <ErrorMessage error={again.error ?? error} />
      {error && provider !== null && (
        <Button
          variant="outline"
          className="justify-self-start"
          disabled={again.isPending}
          onClick={() => again.mutate(provider)}
        >
          Sign in again with {provider}
        </Button>
      )}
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
  const choices: Wanted[] = account.app ? ["codes", "remove"] : ["start"];
  const usable = account.available || account.app;
  return (
    <section aria-labelledby="second-factor" className="grid gap-3">
      <h2 id="second-factor" className="font-semibold">
        Second factor
      </h2>
      <p role="status" className="text-sm">
        {state(account)}
      </p>
      {account.required && !account.second_factor && (
        <p className="text-sm font-medium">This account needs a second factor. Set it up to use the rest.</p>
      )}
      {!usable && (
        <p className="text-sm text-muted-foreground">
          An authenticator app cannot be set up, because the service has no key for secrets. Ask an administrator.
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
          <OwnerForm
            provider={account.provider}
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

function state({ app, email, recovery_codes, external }: Account) {
  if (app) {
    return `The second factor is on. ${recovery_codes} recovery codes are left.`;
  }
  return email
    ? `The second factor is on. Codes go to ${email}.`
    : `The second factor is off. Only the ${external ? "provider" : "password"} protects this account.`;
}

const ADDRESS_SCHEMA = z.object({
  address: required("email address"),
  password: z.string().min(1, "Enter the password"),
});
const EXTERNAL_ADDRESS_SCHEMA = ADDRESS_SCHEMA.extend({ password: z.string() });

function EmailCode({ account }: { account: Account }) {
  const [wanted, setWanted] = useState<"address" | "remove">();
  const [sent, setSent] = useState<{ reference: string; address: string }>();
  const refresh = useRefresh("account", "own-sessions");
  const close = () => {
    setWanted(undefined);
    setSent(undefined);
  };
  const done = () => {
    close();
    return refresh();
  };
  return (
    <section aria-labelledby="email-code" className="grid gap-3">
      <h2 id="email-code" className="font-semibold">
        Second factor by email
      </h2>
      <p className="text-sm text-muted-foreground">
        {account.email && account.app
          ? `Codes go to ${account.email} only after the authenticator app is removed.`
          : "An authenticator app is safer. A code by email is for accounts without one."}
      </p>
      {!account.mail && (
        <p className="text-sm text-muted-foreground">The service cannot send email yet. Ask an administrator.</p>
      )}
      {!wanted && !sent && (
        <div className="flex gap-2">
          {account.mail && (
            <Button variant="outline" onClick={() => setWanted("address")}>
              {account.email ? "Change address" : "Add address"}
            </Button>
          )}
          {account.email && (
            <Button variant="outline" onClick={() => setWanted("remove")}>
              Remove address
            </Button>
          )}
        </div>
      )}
      {(wanted ?? sent) && (
        <div role="group" aria-labelledby="email-code" className="grid max-w-md gap-3 rounded-md border p-4">
          {sent && (
            <>
              <p className="text-sm">A code was sent to {sent.address}. It works for 5 minutes.</p>
              <TextForm
                label="Code"
                action="Confirm"
                send={(code) => api.confirmEmail({ reference: sent.reference, code })}
                onSent={done}
              />
            </>
          )}
          {!sent && <p className="text-sm text-muted-foreground">This ends the other sessions of this account.</p>}
          {!sent && wanted === "address" && <AddressForm provider={account.provider} onSent={setSent} />}
          {!sent && wanted === "remove" && (
            <OwnerForm provider={account.provider} send={api.removeEmail} onSent={done} />
          )}
          <Button variant="ghost" className="justify-self-start" onClick={close}>
            Cancel
          </Button>
        </div>
      )}
    </section>
  );
}

type AddressFormProps = { provider: string | null; onSent: (sent: { reference: string; address: string }) => void };

function AddressForm({ provider, onSent }: AddressFormProps) {
  const { register, handleSubmit, formState } = useForm({
    resolver: zodResolver(provider === null ? ADDRESS_SCHEMA : EXTERNAL_ADDRESS_SCHEMA),
    defaultValues: { address: "", password: "" },
  });
  const { mutate, isPending, error } = useMutation({
    mutationFn: async (input: z.infer<typeof ADDRESS_SCHEMA>) => ({
      reference: await api.askEmail(input),
      address: input.address,
    }),
    onSuccess: onSent,
  });
  return (
    <form noValidate className="grid gap-3" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field
        label="Email address"
        type="email"
        autoComplete="email"
        {...register("address")}
        error={formState.errors.address}
      />
      {provider === null && (
        <Field
          label="Password"
          type="password"
          autoComplete="current-password"
          {...register("password")}
          error={formState.errors.password}
        />
      )}
      <RefusedChange error={error} provider={provider} />
      <Button type="submit" variant="outline" className="justify-self-start" disabled={isPending}>
        Send code
      </Button>
    </form>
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
