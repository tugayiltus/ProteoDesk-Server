"use client";

import { useQueryClient } from "@tanstack/react-query";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { z } from "zod";

import { AccessForm, required } from "@/components/form";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";

const SCHEMA = z.object({ username: required("user name"), password: z.string().min(1, "Enter the password") });
const CODE_SCHEMA = z.object({ code: required("code") });

export default function SignInPage() {
  const router = useRouter();
  const queries = useQueryClient();
  const [reference, setReference] = useState<string>();
  const enter = () => {
    queries.clear();
    router.replace("/users");
  };
  if (reference !== undefined) {
    return (
      <AccessForm
        key="code"
        title="Enter your code"
        description="Enter the code of your authenticator app, or one of your recovery codes."
        schema={CODE_SCHEMA}
        fields={[{ name: "code", label: "Code", autoComplete: "one-time-code", autoFocus: true }]}
        action="Continue"
        send={async ({ code = "" }) => {
          await api.finishSignIn({ reference, code });
          enter();
        }}
      >
        <Button variant="link" className="justify-self-start px-0" onClick={() => setReference(undefined)}>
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
          setReference(further);
        }
      }}
    >
      <Link href="/invite" className="text-sm underline">
        I have an invite code
      </Link>
    </AccessForm>
  );
}
