"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { z } from "zod";

import { Console, Pager } from "@/components/console";
import { Check, Field, Select, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { SecretDialog } from "@/components/secret-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { SCOPE, SCOPES, api, type Token } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const STATES: Record<Token["state"], string> = {
  active: "Active",
  expired: "Expired",
  revoked: "Revoked",
  suspended: "Suspended",
};
const DAYS = [1, 7, 30, 90, 365];
const SCHEMA = z.object({
  name: required("token name"),
  scopes: z.array(SCOPE).min(1, "Choose what the token may do"),
  days: z.string(),
});

export default function TokensPage() {
  return <Console page="/tokens">{() => <Tokens />}</Console>;
}

function Tokens() {
  const [page, setPage] = useState(1);
  const [adding, setAdding] = useState(false);
  const [secret, setSecret] = useState<string>();
  const tokens = useQuery({ queryKey: ["tokens", page], queryFn: () => api.tokens(page) });
  const refresh = useRefresh("tokens");
  const revoke = useMutation({ mutationFn: api.revokeToken, onSettled: refresh });
  return (
    <>
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-xl font-semibold">API tokens</h1>
        <Dialog open={adding} onOpenChange={setAdding}>
          <DialogTrigger asChild>
            <Button>Add token</Button>
          </DialogTrigger>
          <DialogContent>
            <DialogHeader>
              <DialogTitle>Add token</DialogTitle>
              <DialogDescription>
                Scripts use a token instead of a password. Give it only the rights and the time that the script needs.
              </DialogDescription>
            </DialogHeader>
            <TokenForm
              onDone={(token) => {
                setAdding(false);
                setSecret(token);
                return refresh();
              }}
            />
          </DialogContent>
        </Dialog>
      </div>
      <p className="text-sm text-muted-foreground">
        A token is suspended while the account that created it is disabled or is no longer an administrator.
      </p>
      <ErrorMessage error={revoke.error ?? tokens.error} />
      <SecretDialog title="New token" label="Token" secret={secret} onClose={() => setSecret(undefined)}>
        Copy the token now. It is not shown again. Anyone who has it can use it until it expires or is revoked.
      </SecretDialog>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Name</TableHead>
            <TableHead>Rights</TableHead>
            <TableHead>Created by</TableHead>
            <TableHead>Expires</TableHead>
            <TableHead>Last used</TableHead>
            <TableHead>Status</TableHead>
            <TableHead>Actions</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {tokens.data?.items.map((token) => (
            <TableRow key={token.id}>
              <TableCell className="font-medium">{token.name}</TableCell>
              <TableCell>
                <ul>
                  {token.scopes.map((scope) => (
                    <li key={scope}>{SCOPES[scope]}</li>
                  ))}
                </ul>
              </TableCell>
              <TableCell>{token.created_by}</TableCell>
              <TableCell>{localTime(token.expires_at)}</TableCell>
              <TableCell>{token.last_used_at ? localTime(token.last_used_at) : "Never"}</TableCell>
              <TableCell>
                <Badge variant="outline">{STATES[token.state]}</Badge>
              </TableCell>
              <TableCell>
                {(token.state === "active" || token.state === "suspended") && (
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={revoke.isPending}
                    aria-label={`Revoke: ${token.name}`}
                    onClick={() => revoke.mutate(token.id)}
                  >
                    Revoke
                  </Button>
                )}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
      <Pager page={page} list={tokens} noun="tokens" onPage={setPage} />
    </>
  );
}

function TokenForm({ onDone }: { onDone: (token: string) => Promise<void> }) {
  const { register, control, handleSubmit, formState } = useForm({
    resolver: zodResolver(SCHEMA),
    defaultValues: { name: "", scopes: [], days: "7" },
  });
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ name, scopes, days }: z.infer<typeof SCHEMA>) =>
      api.createToken({ name, scopes, days: Number(days) }),
    onSuccess: onDone,
  });
  return (
    <form noValidate className="grid gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field label="Token name" autoComplete="off" {...register("name")} error={formState.errors.name} />
      <Controller
        control={control}
        name="scopes"
        render={({ field, fieldState }) => (
          <fieldset className="grid gap-2">
            <legend className="mb-2 text-sm font-medium">Rights</legend>
            {SCOPE.options.map((scope) => (
              <Check
                key={scope}
                label={SCOPES[scope]}
                checked={field.value.includes(scope)}
                onChange={(checked) =>
                  field.onChange(checked ? [...field.value, scope] : field.value.filter((other) => other !== scope))
                }
              />
            ))}
            {fieldState.error && (
              <p role="alert" className="text-sm text-destructive">
                {fieldState.error.message}
              </p>
            )}
          </fieldset>
        )}
      />
      <Select label="Valid for" {...register("days")}>
        {DAYS.map((days) => (
          <option key={days} value={days}>
            {days === 1 ? "1 day" : `${days} days`}
          </option>
        ))}
      </Select>
      <ErrorMessage error={error} />
      <Button type="submit" disabled={isPending}>
        Create token
      </Button>
    </form>
  );
}
