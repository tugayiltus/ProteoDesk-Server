"use client";

import { useRouter } from "next/navigation";

import { AccessForm, PASSWORD_FIELDS, required, withPassword } from "@/components/form";
import { api } from "@/lib/api";

const SCHEMA = withPassword({ code: required("setup code"), username: required("user name") });

export default function SetupPage() {
  const router = useRouter();
  return (
    <AccessForm
      title="Create the first administrator"
      description="Run the setup-code command on the server. The code works once and expires after 24 hours."
      schema={SCHEMA}
      fields={[
        { name: "code", label: "Setup code", autoComplete: "off" },
        { name: "username", label: "User name", autoComplete: "username" },
        ...PASSWORD_FIELDS,
      ]}
      action="Create administrator"
      send={async ({ code = "", username = "", password = "" }) => {
        await api.setUp({ code, username, password });
        await api.signIn({ username, password });
        router.replace("/users");
      }}
    />
  );
}
