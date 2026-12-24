"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { useForm } from "react-hook-form";
import { z } from "zod";

import { Console } from "@/components/console";
import { Field, Select, TextForm, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { SECURITY, api, type MailSettings } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";

const MAX_PORT = 65535;
const PORT_ERROR = `Enter a port from 1 to ${MAX_PORT}`;
const SCHEMA = z.object({
  host: required("mail server"),
  port: z
    .string()
    .trim()
    .regex(/^\d+$/, PORT_ERROR)
    .refine((port) => Number(port) >= 1 && Number(port) <= MAX_PORT, PORT_ERROR),
  security: z.enum(["tls", "starttls"]),
  username: z.string().trim(),
  // Spaces around a password belong to it.
  password: z.string(),
  sender: required("sender"),
});
const EMPTY: MailSettings = { host: "", port: 465, security: "tls", username: null, sender: "" };

export default function MailPage() {
  return <Console page="/mail">{() => <Mail />}</Console>;
}

function Mail() {
  const settings = useQuery({ queryKey: ["mail"], queryFn: api.mailSettings });
  const [recipient, setRecipient] = useState<string>();
  return (
    <>
      <h1 className="text-xl font-semibold">Email</h1>
      <p className="text-sm text-muted-foreground">
        People who have no authenticator app can sign in with a code by email. Without a working mail server they cannot
        sign in, so send a test message first.
      </p>
      <ErrorMessage error={settings.error} />
      {settings.data === null && (
        <p role="status" className="text-sm">
          Email is not set up.
        </p>
      )}
      {settings.data !== undefined && <SettingsForm saved={settings.data ?? EMPTY} />}
      {settings.data && (
        <section aria-labelledby="test-message" className="grid max-w-md gap-2">
          <h2 id="test-message" className="font-semibold">
            Test message
          </h2>
          <TextForm
            label="Send a test message to"
            action="Send"
            send={async (to) => {
              setRecipient(undefined);
              await api.testMail(to);
              setRecipient(to);
            }}
            onSent={() => undefined}
          />
          <p role="status" className="text-sm">
            {recipient && `The message was sent to ${recipient}.`}
          </p>
        </section>
      )}
    </>
  );
}

function SettingsForm({ saved }: { saved: MailSettings }) {
  const refresh = useRefresh("mail", "account");
  const { register, handleSubmit, formState, resetField } = useForm({
    resolver: zodResolver(SCHEMA),
    defaultValues: { ...saved, port: String(saved.port), username: saved.username ?? "", password: "" },
  });
  const { mutate, isPending, isSuccess, error } = useMutation({
    mutationFn: ({ port, username, password, ...rest }: z.infer<typeof SCHEMA>) =>
      api.saveMailSettings({
        ...rest,
        port: Number(port),
        username: username || undefined,
        password: password || undefined,
      }),
    onSuccess: () => {
      resetField("password");
      return refresh();
    },
  });
  const { errors } = formState;
  return (
    <form noValidate className="grid max-w-md gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field label="Mail server" autoComplete="off" {...register("host")} error={errors.host} />
      <Field label="Port" inputMode="numeric" autoComplete="off" {...register("port")} error={errors.port} />
      <Select label="Encryption" {...register("security")}>
        {Object.entries(SECURITY).map(([value, label]) => (
          <option key={value} value={value}>
            {label}
          </option>
        ))}
      </Select>
      <Field
        label="User name"
        hint="Empty when the mail server needs no sign-in"
        autoComplete="off"
        {...register("username")}
        error={errors.username}
      />
      <Field
        label="Password"
        hint="Never shown. Leave it empty to keep the saved one."
        type="password"
        autoComplete="new-password"
        {...register("password")}
        error={errors.password}
      />
      <Field
        label="Sender"
        hint="The address that messages come from"
        autoComplete="off"
        {...register("sender")}
        error={errors.sender}
      />
      <ErrorMessage error={error} />
      <Button type="submit" className="justify-self-start" disabled={isPending}>
        Save
      </Button>
      <p role="status" className="text-sm">
        {isSuccess && "The settings are saved."}
      </p>
    </form>
  );
}
