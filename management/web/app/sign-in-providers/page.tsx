"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState, type ReactNode } from "react";
import { Controller, useFieldArray, useForm } from "react-hook-form";
import { z } from "zod";

import { Console, Delete } from "@/components/console";
import { Check, Field, Select, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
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
import { api, type Provider } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const SCHEMA = z.object({
  name: required("name"),
  issuer: required("issuer"),
  client_id: required("client ID"),
  secret: z.string().trim(),
  sign_up: z.boolean(),
  checks_factor: z.boolean(),
  groups: z.array(z.object({ name: required("group"), user_group_id: z.string().min(1, "Choose a user group") })),
});
const EMPTY = { name: "", issuer: "", client_id: "", sign_up: false, checks_factor: false, groups: [] };

export default function ProvidersPage() {
  return <Console page="/sign-in-providers">{() => <Providers />}</Console>;
}

function Providers() {
  const providers = useQuery({ queryKey: ["providers"], queryFn: api.providers });
  const { callback, ready, items } = providers.data ?? {};
  return (
    <>
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-xl font-semibold">Sign-in providers</h1>
        {callback && ready && (
          <ProviderDialog title="Add provider" trigger={<Button>Add provider</Button>}>
            {(close) => <ProviderForm onSaved={close} />}
          </ProviderDialog>
        )}
      </div>
      <p className="text-sm text-muted-foreground">
        People can sign in with their account at an OpenID Connect provider, such as Microsoft Entra ID or Keycloak.
      </p>
      <ErrorMessage error={providers.error} />
      {providers.data && !(callback && ready) && (
        <p className="text-sm font-medium">
          The service needs its public address and its key for secrets before a provider can be added.
        </p>
      )}
      {callback && (
        <p className="text-sm">
          Enter this redirect address at the provider: <code className="break-all">{callback}</code>
        </p>
      )}
      {items?.length === 0 && (
        <p role="status" className="text-sm">
          There are no providers.
        </p>
      )}
      {items && items.length > 0 && (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead>Issuer</TableHead>
              <TableHead>Accounts</TableHead>
              <TableHead>Actions</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {items.map((provider) => (
              <TableRow key={provider.id}>
                <TableCell className="font-medium">{provider.name}</TableCell>
                <TableCell className="break-all whitespace-normal">{provider.issuer}</TableCell>
                <TableCell>{provider.accounts}</TableCell>
                <TableCell>
                  <ProviderDialog
                    title={provider.name}
                    trigger={
                      <Button variant="outline" size="sm" aria-label={`Open: ${provider.name}`}>
                        Open
                      </Button>
                    }
                  >
                    {(close) => <Details provider={provider} onSaved={close} />}
                  </ProviderDialog>
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </>
  );
}

type ProviderDialogProps = { title: string; trigger: ReactNode; children: (close: () => void) => ReactNode };

function ProviderDialog({ title, trigger, children }: ProviderDialogProps) {
  const [open, setOpen] = useState(false);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>{trigger}</DialogTrigger>
      <DialogContent className="max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>
            Register this service at the provider first. It then gives you an ID and a secret.
          </DialogDescription>
        </DialogHeader>
        {children(() => setOpen(false))}
      </DialogContent>
    </Dialog>
  );
}

function Details({ provider, onSaved }: { provider: Provider; onSaved: () => void }) {
  const refresh = useRefresh("providers", "users");
  return (
    <>
      <ProviderForm provider={provider} onSaved={onSaved} />
      <Delete
        noun="provider"
        name={provider.name}
        effect={`This ends the sessions of its ${provider.accounts} accounts. They stay, but each one needs a new invite.`}
        send={async () => {
          await api.deleteProvider(provider.id);
          await refresh();
        }}
      />
    </>
  );
}

function ProviderForm({ provider, onSaved }: { provider?: Provider; onSaved: () => void }) {
  const refresh = useRefresh("providers");
  const userGroups = useQuery({ queryKey: ["user-groups", "all"], queryFn: api.allUserGroups });
  const { register, control, handleSubmit, formState } = useForm({
    resolver: zodResolver(SCHEMA),
    defaultValues: { ...EMPTY, ...provider, secret: "" },
  });
  const groups = useFieldArray({ control, name: "groups" });
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ secret, ...rest }: z.infer<typeof SCHEMA>) =>
      api.saveProvider(provider?.id, { ...rest, secret: secret || undefined }),
    onSuccess: async () => {
      await refresh();
      onSaved();
    },
  });
  const { errors } = formState;
  return (
    <form noValidate className="grid gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field
        label="Name"
        hint="People see it on the sign-in page"
        autoComplete="off"
        {...register("name")}
        error={errors.name}
      />
      <Field
        label="Issuer"
        hint={
          provider
            ? "Cannot change, because the accounts belong to it"
            : "For Entra ID: https://login.microsoftonline.com/<tenant ID>/v2.0"
        }
        autoComplete="off"
        readOnly={provider !== undefined}
        {...register("issuer")}
        error={errors.issuer}
      />
      <Field label="Client ID" autoComplete="off" {...register("client_id")} error={errors.client_id} />
      <Field
        label="Client secret"
        hint={provider ? "Never shown. Leave it empty to keep the saved one." : "Never shown again"}
        type="password"
        autoComplete="new-password"
        {...register("secret")}
        error={errors.secret}
      />
      <Controller
        control={control}
        name="sign_up"
        render={({ field }) => (
          <Check label="Create an account at the first sign-in" checked={field.value} onChange={field.onChange} />
        )}
      />
      <Controller
        control={control}
        name="checks_factor"
        render={({ field }) => (
          <Check label="The provider already checks a second factor" checked={field.value} onChange={field.onChange} />
        )}
      />
      <fieldset className="grid gap-3">
        <legend className="mb-1 text-sm font-medium">Groups</legend>
        <p className="text-sm text-muted-foreground">
          At each sign-in, membership in these user groups follows the provider. Other user groups stay as they are.
        </p>
        {groups.fields.map((group, index) => (
          <div key={group.id} className="grid gap-2 rounded-md border p-3">
            <Field
              label="Group at the provider"
              hint="The value in the claim groups. Entra ID sends the object ID."
              autoComplete="off"
              {...register(`groups.${index}.name`)}
              error={errors.groups?.[index]?.name}
            />
            <Select label="User group" {...register(`groups.${index}.user_group_id`)}>
              <option value="">Choose a group</option>
              {userGroups.data?.map(({ id, name }) => (
                <option key={id} value={id}>
                  {name}
                </option>
              ))}
            </Select>
            {errors.groups?.[index]?.user_group_id && (
              <p role="alert" className="text-sm text-destructive">
                {errors.groups[index].user_group_id.message}
              </p>
            )}
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="justify-self-start"
              aria-label={`Remove group ${index + 1}`}
              onClick={() => groups.remove(index)}
            >
              Remove
            </Button>
          </div>
        ))}
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="justify-self-start"
          onClick={() => groups.append({ name: "", user_group_id: "" })}
        >
          Add group
        </Button>
      </fieldset>
      <ErrorMessage error={error ?? userGroups.error} />
      <Button type="submit" className="justify-self-start" disabled={isPending}>
        Save
      </Button>
    </form>
  );
}
