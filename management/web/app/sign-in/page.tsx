"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { z } from "zod";

import { AccessForm, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type FurtherStep } from "@/lib/api";

const SCHEMA = z.object({ username: required("user name"), password: z.string().min(1, "Enter the password") });
const CODE_SCHEMA = z.object({ code: required("code") });

const DESCRIPTIONS = {
  app: "Enter the code of your authenticator app, or one of your recovery codes.",
  email: "Enter the code that was sent to your email address. It works for 5 minutes.",
} as const;

export default function SignInPage() {
  const router = useRouter();
  const queries = useQueryClient();
  const [step, setStep] = useState<FurtherStep>();
  const enter = () => {
    queries.clear();
    router.replace("/users");
  };
  if (step) {
    return (
      <AccessForm
        key="code"
        title="Enter your code"
        description={DESCRIPTIONS[step.by]}
        schema={CODE_SCHEMA}
        fields={[{ name: "code", label: "Code", autoComplete: "one-time-code", autoFocus: true }]}
        action="Continue"
        send={async ({ code = "" }) => {
          await api.finishSignIn({ reference: step.reference, code });
          enter();
        }}
      >
        <Button variant="link" className="justify-self-start px-0" onClick={() => setStep(undefined)}>
          Start again
        </Button>
      </AccessForm>
    );
  }
  return (
    <AccessForm
      key="password"
      title="Sign in"
      description="Manage ProteoDesk, or protect your own account."
      schema={SCHEMA}
      fields={[
        { name: "username", label: "User name", autoComplete: "username" },
        { name: "password", label: "Password", type: "password", autoComplete: "current-password" },
      ]}
      action="Sign in"
      send={async ({ username = "", password = "" }) => {
        const further = await api.signIn({ username, password });
        if (further === undefined) {
          enter();
        } else {
          setStep(further);
        }
      }}
    >
      <Providers />
      <Link href="/invite" className="text-sm underline">
        I have an invite code
      </Link>
    </AccessForm>
  );
}

function Providers() {
  const names = useQuery({ queryKey: ["provider-names"], queryFn: api.providerNames });
  const start = useMutation({ mutationFn: (provider: string) => api.startWithProvider({ provider }) });
  return (
    <>
      {names.data?.map((name) => (
        <Button key={name} variant="outline" disabled={start.isPending} onClick={() => start.mutate(name)}>
          Sign in with {name}
        </Button>
      ))}
      <ErrorMessage error={start.error ?? names.error} />
    </>
  );
}
