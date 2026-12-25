"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense, useEffect, useState, type ReactNode } from "react";
import { z } from "zod";

import { AccessForm, required } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type PendingSignIn } from "@/lib/api";

const CODE_SCHEMA = z.object({ code: required("code") });
const NO_CODE_SCHEMA = z.object({});
const CODES = {
  app: "Enter the code of your authenticator app, or one of your recovery codes.",
  email: "Enter the code that was sent to your email address.",
} as const;
/** Why the service ended a sign-in when the browser came back from the provider. */
const PROBLEMS: Record<string, string> = {
  expired: "This sign-in took too long or was already used. Start again.",
  refused: "The provider did not sign you in.",
  unavailable: "The provider cannot be reached. Try again later.",
  invalid: "The answer of the provider is not valid. Tell your administrator if this happens again.",
  "not-invited": "There is no account for you yet. Ask your administrator for an invite.",
  "name-taken": "Another account already has your user name. Your administrator can invite you to your account.",
  "name-unusable": "The provider sent no user name that can be used here. Ask your administrator.",
  "other-account": "You already have another account here, so this invite cannot be used.",
  disabled: "Your account is disabled.",
  "code-not-sent": "The email with your code could not be sent. Try again later.",
};

export default function ExternalPage() {
  return (
    <Suspense>
      <External />
    </Suspense>
  );
}

function External() {
  const problem = useSearchParams().get("problem");
  return problem === null ? (
    <Pending />
  ) : (
    <Ended title="You are not signed in">
      <p>{PROBLEMS[problem] ?? "The sign-in did not work."}</p>
    </Ended>
  );
}

function Pending() {
  // It is read once: a second look after the confirmation would find nothing.
  const pending = useQuery({ queryKey: ["external"], queryFn: api.pendingSignIn, staleTime: Infinity, retry: false });
  const [end, setEnd] = useState<"app" | "cancelled">();
  if (end === "app") {
    return (
      <main className="mx-auto grid min-h-screen max-w-md content-center gap-2 p-4" role="status">
        <h1 className="text-xl font-semibold">You are signed in</h1>
        <p>Go back to the app. You can close this page.</p>
      </main>
    );
  }
  if (end === "cancelled") {
    return (
      <Ended title="Nothing was signed in">
        <p>The sign-in was cancelled.</p>
      </Ended>
    );
  }
  if (!pending.data) {
    return pending.error ? (
      <Ended title="You are not signed in">
        <ErrorMessage error={pending.error} />
      </Ended>
    ) : (
      <Waiting />
    );
  }
  const { flow, device, binds, by } = pending.data;
  if (!device && !binds && !by) {
    return <Enter flow={flow} />;
  }
  return <Confirmation pending={pending.data} onEnd={setEnd} />;
}

const Waiting = () => (
  <main className="mx-auto max-w-md p-4">
    <p role="status">Signing in</p>
  </main>
);

function Ended({ title, children }: { title: string; children: ReactNode }) {
  return (
    <main className="mx-auto grid min-h-screen max-w-md content-center gap-2 p-4">
      <h1 className="text-xl font-semibold">{title}</h1>
      {children}
      <Link href="/sign-in" className="justify-self-start underline">
        Back to the sign-in page
      </Link>
    </main>
  );
}

function useEnter() {
  const router = useRouter();
  const queries = useQueryClient();
  return () => {
    queries.clear();
    router.replace("/users");
  };
}

/** Opens the console without a question: this browser started the sign-in itself. */
function Enter({ flow }: { flow: string }) {
  const enter = useEnter();
  const { mutate, error } = useMutation({ mutationFn: () => api.openWithProvider(flow), onSuccess: enter });
  useEffect(() => mutate(), [mutate]);
  return error ? (
    <Ended title="You are not signed in">
      <ErrorMessage error={error} />
    </Ended>
  ) : (
    <Waiting />
  );
}

type ConfirmationProps = { pending: PendingSignIn; onEnd: (end: "app" | "cancelled") => void };

function Confirmation({ pending, onEnd }: ConfirmationProps) {
  const { flow, provider, username, device, binds, by } = pending;
  const enter = useEnter();
  const cancel = useMutation({ mutationFn: api.cancelProvider, onSuccess: () => onEnd("cancelled") });
  const confirm = async (code?: string) => {
    if (device) {
      await api.confirmDevice(flow, code);
      onEnd("app");
    } else {
      await api.openWithProvider(flow, code);
      enter();
    }
  };
  const action = device ? "Sign in this device" : binds ? "Use the provider" : "Continue";
  return (
    <AccessForm
      title="Confirm your sign-in"
      description={`${provider} knows you as the account ${username}.`}
      schema={by ? CODE_SCHEMA : NO_CODE_SCHEMA}
      fields={
        by ? [{ name: "code", label: "Code", hint: CODES[by], autoComplete: "one-time-code", autoFocus: true }] : []
      }
      action={action}
      before={
        <>
          {device && (
            <>
              <p className="text-sm">This device will be signed in with your account:</p>
              <dl className="grid grid-cols-[auto_1fr] gap-x-4 text-sm">
                <dt>Name</dt>
                <dd>{device.name || "Unknown"}</dd>
                <dt>ID</dt>
                <dd>{device.id}</dd>
                <dt>Network address</dt>
                <dd>{device.address}</dd>
              </dl>
              <p className="text-sm font-medium">
                Continue only if you just started this on your own device. If someone sent you here, cancel.
              </p>
            </>
          )}
          {binds && (
            <p className="text-sm font-medium">
              From now on you sign in to this account only with {provider}. Its password stops working.
            </p>
          )}
        </>
      }
      send={({ code }) => confirm(code)}
    >
      <ErrorMessage error={cancel.error} />
      <Button
        variant="outline"
        className="justify-self-start"
        disabled={cancel.isPending}
        onClick={() => cancel.mutate()}
      >
        Cancel
      </Button>
    </AccessForm>
  );
}
