"use client";

import { useQueryClient } from "@tanstack/react-query";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { z } from "zod";

import { AccessForm, required } from "@/components/form";
import { api } from "@/lib/api";

const SCHEMA = z.object({ username: required("user name"), password: z.string().min(1, "Enter the password") });

export default function SignInPage() {
  const router = useRouter();
  const queries = useQueryClient();
  return (
    <AccessForm
      title="Sign in"
      description="The console is for administrators."
      schema={SCHEMA}
      fields={[
        { name: "username", label: "User name", autoComplete: "username" },
        { name: "password", label: "Password", type: "password", autoComplete: "current-password" },
      ]}
      action="Sign in"
      send={async ({ username = "", password = "" }) => {
        await api.signIn({ username, password });
        queries.clear();
        router.replace("/users");
      }}
    >
      <Link href="/invite" className="text-sm underline">
        I have an invite code
      </Link>
    </AccessForm>
  );
}
