"use client";

import { zodResolver } from "@hookform/resolvers/zod";
import { useMutation } from "@tanstack/react-query";
import { useId, type ComponentProps, type ReactNode } from "react";
import { useForm, type FieldError } from "react-hook-form";
import { z } from "zod";

import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { cn } from "@/lib/utils";

export const required = (name: string) => z.string().trim().min(1, `Enter the ${name}`);

export const PASSWORD_FIELDS = [
  {
    name: "password",
    label: "Password",
    hint: "At least 12 characters",
    type: "password",
    autoComplete: "new-password",
  },
  { name: "repeat", label: "Repeat password", type: "password", autoComplete: "new-password" },
] as const;

/** Adds a new password, typed twice, to the other fields of a form. */
export const withPassword = (fields: Record<string, z.ZodString>) =>
  z
    .object({ ...fields, password: z.string().min(12, "Use at least 12 characters"), repeat: z.string() })
    .refine((values) => values.password === values.repeat, {
      path: ["repeat"],
      message: "The passwords are different",
    });

type FieldProps = ComponentProps<typeof Input> & { label: string; hint?: string; error?: FieldError };

/** A labelled input whose hint and error are announced with it. */
export function Field({ label, hint, error, ...input }: FieldProps) {
  const id = useId();
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>{label}</Label>
      <Input id={id} aria-invalid={Boolean(error)} aria-describedby={`${id}-help`} {...input} />
      <p
        id={`${id}-help`}
        role={error && "alert"}
        className={error ? "text-sm text-destructive" : "text-sm text-muted-foreground"}
      >
        {error?.message ?? hint}
      </p>
    </div>
  );
}

/** A labelled list of choices. */
export function Select({ label, className, ...select }: ComponentProps<"select"> & { label: string }) {
  const id = useId();
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>{label}</Label>
      <select id={id} className={cn("h-9 rounded-md border bg-background px-3 text-sm", className)} {...select} />
    </div>
  );
}

type CheckProps = { label: string; checked: boolean; disabled?: boolean; onChange: (checked: boolean) => void };

export function Check({ label, checked, disabled, onChange }: CheckProps) {
  const id = useId();
  return (
    <div className="flex items-center gap-2">
      <Checkbox id={id} checked={checked} disabled={disabled} onCheckedChange={(value) => onChange(value === true)} />
      <Label htmlFor={id}>{label}</Label>
    </div>
  );
}

type TextFormProps = {
  label: string;
  action: string;
  type?: "password";
  autoComplete?: string;
  initial?: string;
  send: (text: string) => Promise<unknown>;
  /** Runs after the form is ready for the next text, so that a slow reload never clears what is typed meanwhile. */
  onSent: () => unknown;
};

/** One text and a button, such as a name to add or change. */
export function TextForm({
  label,
  action,
  type,
  autoComplete = type ? "current-password" : "off",
  initial = "",
  send,
  onSent,
}: TextFormProps) {
  // Spaces around a password belong to it.
  const schema = z.object({ text: type ? z.string().min(1, "Enter the password") : required(label.toLowerCase()) });
  const { register, handleSubmit, formState, reset } = useForm({
    resolver: zodResolver(schema),
    defaultValues: { text: initial },
  });
  const { mutate, isPending, error } = useMutation({
    mutationFn: ({ text }: { text: string }) => send(text),
    onSuccess: (_, { text }) => {
      reset({ text: initial && text });
      onSent();
    },
  });
  return (
    <form noValidate className="grid gap-2" onSubmit={handleSubmit((values) => mutate(values))}>
      <Field
        label={label}
        type={type}
        autoComplete={autoComplete}
        readOnly={isPending}
        {...register("text")}
        error={formState.errors.text}
      />
      <ErrorMessage error={error} />
      <Button type="submit" variant="outline" className="justify-self-start" disabled={isPending}>
        {action}
      </Button>
    </form>
  );
}

type Values = Record<string, string>;
type AccessFormProps = {
  title: string;
  description: string;
  schema: z.ZodType<Values, Values>;
  fields: {
    name: string;
    label: string;
    hint?: string;
    type?: "password";
    autoComplete: string;
    autoFocus?: boolean;
  }[];
  action: string;
  send: (values: Values) => Promise<unknown>;
  /** What the person has to read before the fields. */
  before?: ReactNode;
  children?: ReactNode;
};

/** The page of a person who is not signed in: one card with one form. */
export function AccessForm({ title, description, schema, fields, action, send, before, children }: AccessFormProps) {
  const defaultValues = Object.fromEntries(fields.map(({ name }) => [name, ""]));
  const { register, handleSubmit, formState } = useForm({ resolver: zodResolver(schema), defaultValues });
  const { mutate, isPending, error } = useMutation({ mutationFn: send });
  return (
    <main className="mx-auto grid min-h-screen max-w-md content-center p-4">
      <Card>
        <CardHeader>
          <h1 className="text-xl font-semibold">{title}</h1>
          <CardDescription>{description}</CardDescription>
        </CardHeader>
        <CardContent className="grid gap-4">
          {before}
          <form noValidate className="grid gap-4" onSubmit={handleSubmit((values) => mutate(values))}>
            {fields.map(({ name, ...field }) => (
              <Field key={name} {...field} {...register(name)} error={formState.errors[name]} />
            ))}
            <ErrorMessage error={error} />
            <Button type="submit" disabled={isPending}>
              {action}
            </Button>
          </form>
          {children}
        </CardContent>
      </Card>
    </main>
  );
}
