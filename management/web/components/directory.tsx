"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Controller, FormProvider, useForm } from "react-hook-form";
import { z } from "zod";

import { Delete } from "@/components/console";
import { Check, Field, Select, required } from "@/components/form";
import { GROUPS, GroupMapping } from "@/components/group-mapping";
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
import { api, type Directory as Saved } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const SCHEMA = z.object({
  name: required("name"),
  url: required("address"),
  search_account: required("search account"),
  password: z.string(),
  base: required("base"),
  people: required("filter"),
  login_attribute: required("attribute"),
  id_attribute: z.enum(["objectGUID", "entryUUID"]),
  sign_up: z.boolean(),
  groups: GROUPS,
});
/** What fits an Active Directory. */
const EMPTY = {
  name: "",
  url: "",
  search_account: "",
  base: "",
  people: "(&(objectCategory=person)(objectClass=user))",
  login_attribute: "sAMAccountName",
  id_attribute: "objectGUID" as const,
  sign_up: false,
  groups: [],
};

/** The one directory of the service, on the page of the sign-in providers. */
export function Directory() {
  const [open, setOpen] = useState(false);
  const settings = useQuery({ queryKey: ["directory"], queryFn: api.directory });
  const { ready, directory } = settings.data ?? {};
  const action = directory ? "Open directory" : "Add directory";
  return (
    <section aria-labelledby="directory" className="grid gap-3">
      <div className="flex items-center justify-between gap-4">
        <h2 id="directory" className="text-lg font-semibold">
          Directory
        </h2>
        {(ready || directory) && (
          <Dialog open={open} onOpenChange={setOpen}>
            <DialogTrigger asChild>
              <Button variant={directory ? "outline" : "default"}>{action}</Button>
            </DialogTrigger>
            <DialogContent className="max-h-[90vh] overflow-y-auto">
              <DialogHeader>
                <DialogTitle>{directory?.name ?? action}</DialogTitle>
                <DialogDescription>
                  The service searches with an account that only needs to read. The connection is always encrypted.
                </DialogDescription>
              </DialogHeader>
              <DirectoryForm directory={directory ?? undefined} onSaved={() => setOpen(false)} />
              {directory && <Remove directory={directory} />}
            </DialogContent>
          </Dialog>
        )}
      </div>
      <p className="text-sm text-muted-foreground">
        People can sign in with their user name and password of an Active Directory or another LDAP directory.
      </p>
      <ErrorMessage error={settings.error} />
      {ready === false && (
        <p className="text-sm font-medium">The service needs its key for secrets before a directory can be used.</p>
      )}
      {directory === null && (
        <p role="status" className="text-sm">
          There is no directory.
        </p>
      )}
      {directory && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1 text-sm">
          <dt className="font-medium">Name</dt>
          <dd>{directory.name}</dd>
          <dt className="font-medium">Address</dt>
          <dd className="break-all">{directory.url}</dd>
          <dt className="font-medium">Accounts</dt>
          <dd>{directory.accounts}</dd>
          <dt className="font-medium">Last answer</dt>
          <dd>{new Date(directory.answered_at).toLocaleString()}</dd>
        </dl>
      )}
    </section>
  );
}

function Remove({ directory }: { directory: Saved }) {
  const refresh = useRefresh("directory", "users");
  return (
    <Delete
      noun="directory"
      name={directory.name}
      effect={`This ends the sessions of its ${directory.accounts} accounts. They stay, but each one needs a new invite.`}
      send={async () => {
        await api.deleteDirectory();
        await refresh();
      }}
    />
  );
}

function DirectoryForm({ directory, onSaved }: { directory?: Saved; onSaved: () => void }) {
  const refresh = useRefresh("directory");
  const form = useForm({
    resolver: zodResolver(SCHEMA),
    defaultValues: { ...EMPTY, ...directory, password: "" },
  });
  const { register, control, handleSubmit, formState } = form;
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ password, ...rest }: z.infer<typeof SCHEMA>) =>
      api.saveDirectory({ ...rest, password: password || undefined }),
    onSuccess: async () => {
      await refresh();
      onSaved();
    },
  });
  const { errors } = formState;
  const text = { autoComplete: "off" };
  return (
    <FormProvider {...form}>
      <form noValidate className="grid gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
        <Field label="Name" {...text} {...register("name")} error={errors.name} />
        <Field
          label="Address"
          hint="ldaps://dc1.example.com, or ldap:// for a server that encrypts with StartTLS"
          {...text}
          {...register("url")}
          error={errors.url}
        />
        <Field
          label="Search account"
          hint="Its full name, such as CN=ProteoDesk,OU=Services,DC=example,DC=com"
          {...text}
          {...register("search_account")}
          error={errors.search_account}
        />
        <Field
          label="Password of the search account"
          hint={directory ? "Never shown. Leave it empty to keep the saved one." : "Never shown again"}
          type="password"
          autoComplete="new-password"
          {...register("password")}
          error={errors.password}
        />
        <Field
          label="Base"
          hint="Where the search starts, such as DC=example,DC=com"
          {...text}
          {...register("base")}
          error={errors.base}
        />
        <Field
          label="Filter for people"
          hint="For OpenLDAP: (objectClass=inetOrgPerson)"
          {...text}
          {...register("people")}
          error={errors.people}
        />
        <Field
          label="Attribute of the user name"
          hint="For OpenLDAP: uid"
          {...text}
          {...register("login_attribute")}
          error={errors.login_attribute}
        />
        <Select label="Attribute of the ID" {...register("id_attribute")}>
          <option value="objectGUID">objectGUID (Active Directory)</option>
          <option value="entryUUID">entryUUID (OpenLDAP and others)</option>
        </Select>
        <Controller
          control={control}
          name="sign_up"
          render={({ field }) => (
            <Check label="Create an account at the first sign-in" checked={field.value} onChange={field.onChange} />
          )}
        />
        <GroupMapping
          label="Group in the directory"
          hint="Its full name, such as CN=Support,OU=Groups,DC=example,DC=com. Members of groups inside it do not count."
          when="At each sign-in and every 15 minutes"
        />
        <ErrorMessage error={error} />
        <Button type="submit" className="justify-self-start" disabled={isPending}>
          Save
        </Button>
      </form>
    </FormProvider>
  );
}
