"use client";

import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { z } from "zod";

import { AccessForm, PASSWORD_FIELDS, required, withPassword } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";

const CODE_SCHEMA = z.object({ code: required("invite code") });
const PASSWORD_SCHEMA = withPassword({});
const DIRECTORY_SCHEMA = z.object({
  username: required("user name"),
  password: z.string().min(1, "Enter your password"),
});

export default function InvitePage() {
  const router = useRouter();
  const [invite, setInvite] = useState<{ code: string; provider: string | null; directory: boolean }>();
  const [done, setDone] = useState<string>();
  if (done) {
    return (
      <main className="mx-auto grid min-h-screen max-w-md content-center gap-2 p-4" role="status">
        <h1 className="text-xl font-semibold">{done}</h1>
        <p>Sign in with your user name in the ProteoDesk or RustDesk app.</p>
        <button type="button" className="justify-self-start underline" onClick={() => router.push("/sign-in")}>
          Administrators sign in to the console
        </button>
      </main>
    );
  }
  if (!invite) {
    return (
      <AccessForm
        key="code"
        title="Accept your invite"
        description="Enter the code from your administrator."
        schema={CODE_SCHEMA}
        fields={[{ name: "code", label: "Invite code", autoComplete: "off" }]}
        action="Continue"
        send={async ({ code = "" }) => setInvite({ code, ...(await api.lookAtInvite(code)) })}
      />
    );
  }
  if (invite.directory) {
    return (
      <AccessForm
        key="directory"
        title="Accept your invite"
        description={`Enter your user name and password of ${invite.provider}. This account then uses them, and no other password.`}
        schema={DIRECTORY_SCHEMA}
        fields={[
          { name: "username", label: "User name", autoComplete: "username" },
          { name: "password", label: "Password", type: "password", autoComplete: "current-password" },
        ]}
        action="Accept"
        send={async ({ username = "", password = "" }) => {
          await api.acceptWithDirectory({ code: invite.code, username, password });
          setDone("Your account is ready");
        }}
      />
    );
  }
  if (invite.provider !== null) {
    return <ToProvider code={invite.code} provider={invite.provider} />;
  }
  return (
    <AccessForm
      key="password"
      title="Accept your invite"
      description="Choose a password."
      schema={PASSWORD_SCHEMA}
      fields={[...PASSWORD_FIELDS]}
      action="Set password"
      send={async ({ password = "" }) => {
        await api.acceptInvite({ code: invite.code, password });
        setDone("Your password is set");
      }}
    />
  );
}

function ToProvider({ code, provider }: { code: string; provider: string }) {
  const start = useMutation({ mutationFn: () => api.startWithProvider({ invite: code }) });
  return (
    <main className="mx-auto grid min-h-screen max-w-md content-center gap-4 p-4">
      <h1 className="text-xl font-semibold">Accept your invite</h1>
      <p>This account will sign in with {provider}, not with a password.</p>
      <ErrorMessage error={start.error} />
      <Button className="justify-self-start" disabled={start.isPending} onClick={() => start.mutate()}>
        Continue to {provider}
      </Button>
    </main>
  );
}
