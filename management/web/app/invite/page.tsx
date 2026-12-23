"use client";

import { useRouter } from "next/navigation";
import { useState } from "react";

import { AccessForm, PASSWORD_FIELDS, required, withPassword } from "@/components/form";
import { api } from "@/lib/api";

const SCHEMA = withPassword({ code: required("invite code") });

export default function InvitePage() {
  const router = useRouter();
  const [done, setDone] = useState(false);
  if (done) {
    return (
      <main className="mx-auto grid min-h-screen max-w-md content-center gap-2 p-4" role="status">
        <h1 className="text-xl font-semibold">Your password is set</h1>
        <p>Sign in with your user name in the ProteoDesk or RustDesk app.</p>
        <button type="button" className="justify-self-start underline" onClick={() => router.push("/sign-in")}>
          Administrators sign in to the console
        </button>
      </main>
    );
  }
  return (
    <AccessForm
      title="Accept your invite"
      description="Enter the code from your administrator and choose a password."
      schema={SCHEMA}
      fields={[{ name: "code", label: "Invite code", autoComplete: "off" }, ...PASSWORD_FIELDS]}
      action="Set password"
      send={async ({ code = "", password = "" }) => {
        await api.acceptInvite({ code, password });
        setDone(true);
      }}
    />
  );
}
