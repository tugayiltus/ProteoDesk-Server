"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { z } from "zod";

import { Check, Field, Select, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { SecretDialog } from "@/components/secret-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { api, type Session } from "@/lib/api";

const SCHEMA = z.object({
  username: required("user name"),
  display_name: z.string().trim(),
  is_admin: z.boolean(),
  user_group_id: z.string(),
});

type InviteDialogProps = { session: Session; onInvited: () => Promise<void> };

export function InviteDialog({ session, onInvited }: InviteDialogProps) {
  const [open, setOpen] = useState(false);
  const [code, setCode] = useState<string>();
  return (
    <>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogTrigger asChild>
          <Button>Add account</Button>
        </DialogTrigger>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add account</DialogTitle>
            <DialogDescription>You get a code for the person, who then chooses a password.</DialogDescription>
          </DialogHeader>
          <InviteForm
            session={session}
            onDone={async (newCode) => {
              setOpen(false);
              setCode(newCode);
              await onInvited();
            }}
          />
        </DialogContent>
      </Dialog>
      <InviteCode code={code} onClose={() => setCode(undefined)} />
    </>
  );
}

function InviteForm({ session, onDone }: { session: Session; onDone: (code: string) => Promise<void> }) {
  const groups = useQuery({ queryKey: ["user-groups", "all"], queryFn: api.allUserGroups });
  const { register, control, handleSubmit, formState } = useForm({
    resolver: zodResolver(SCHEMA),
    defaultValues: { username: "", display_name: "", is_admin: false, user_group_id: "" },
  });
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ username, display_name, is_admin, user_group_id }: z.infer<typeof SCHEMA>) =>
      api.invite({
        username,
        is_admin,
        display_name: display_name || undefined,
        user_group_id: user_group_id || undefined,
      }),
    onSuccess: onDone,
  });
  return (
    <form noValidate className="grid gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field label="User name" autoComplete="off" {...register("username")} error={formState.errors.username} />
      <Field
        label="Display name"
        hint="Optional"
        autoComplete="off"
        {...register("display_name")}
        error={formState.errors.display_name}
      />
      <Select label="User group" {...register("user_group_id")}>
        <option value="">{session.is_admin ? "None" : "Choose a group"}</option>
        {groups.data
          ?.filter((group) => group.manageable)
          .map((group) => (
            <option key={group.id} value={group.id}>
              {group.name}
            </option>
          ))}
      </Select>
      {session.is_admin && (
        <Controller
          control={control}
          name="is_admin"
          render={({ field }) => <Check label="Administrator" checked={field.value} onChange={field.onChange} />}
        />
      )}
      <ErrorMessage error={error ?? groups.error} />
      <Button type="submit" disabled={isPending}>
        Create invite
      </Button>
    </form>
  );
}

/** Shows a new code once. It cannot be read again later. */
export function InviteCode({ code, onClose }: { code: string | undefined; onClose: () => void }) {
  return (
    <SecretDialog title="Invite code" label="Code" secret={code} onClose={onClose}>
      Give this code to the person over a safe channel. It works once and is not shown again. They enter it on the
      invite page, linked from the sign-in page.
    </SecretDialog>
  );
}
