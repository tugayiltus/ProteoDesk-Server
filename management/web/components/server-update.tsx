import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { Check, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, type ServerPlan, type ServerRun } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const POLL_MS = 3000;
const STEPS: Record<ServerRun["step"], string> = {
  check_space: "Checking the free space",
  fetch: "Loading the images",
  back_up: "Making a backup",
  test_backup: "Testing the backup",
  replace: "Replacing the services",
  check_health: "Checking the services",
  go_back: "Going back to the version from before",
};
const OUTCOMES: Record<NonNullable<ServerRun["outcome"]>, string> = {
  installed: "Installed",
  failed: "Failed, nothing was changed",
  recovered: "The version from before runs again",
  not_recovered: "Going back failed. Look at the log of the helper on the host",
};

export function ServerUpdate() {
  const refresh = useRefresh("updates", "audit");
  const status = useQuery({
    queryKey: ["updates", "server"],
    queryFn: api.serverStatus,
    // The service itself stops for a while during an update. The last answer stays, and so does the wait.
    refetchInterval: ({ state: { data } }) => (data?.helper && data.run && !data.run.outcome ? POLL_MS : false),
  });
  const server = status.data;
  return (
    <section aria-labelledby="server-update" className="grid gap-2">
      <h2 id="server-update" className="font-semibold">
        Server
      </h2>
      <ErrorMessage error={status.error} />
      {server?.helper === false && (
        <p className="text-sm text-muted-foreground">
          No update helper is configured, so the server has to be updated on its host.
        </p>
      )}
      {server?.helper && (
        <>
          <p>Installed version: {server.version}</p>
          {server.run && <LastRun run={server.run} onChange={refresh} />}
          {(!server.run || server.run.outcome) && <NextUpdate onStart={refresh} />}
        </>
      )}
    </section>
  );
}

function LastRun({ run, onChange }: { run: ServerRun; onChange: () => unknown }) {
  const { mutate, isPending, error } = useMutation({ mutationFn: api.recoverServer, onSuccess: onChange });
  const canGoBack = run.outcome === "installed" || run.outcome === "not_recovered";
  return (
    <>
      <p role="status">
        Update to {run.version}, {localTime(run.started_at)}: {run.outcome ? OUTCOMES[run.outcome] : STEPS[run.step]}
        {run.reason && ` (${run.reason})`}
      </p>
      <ErrorMessage error={error} />
      {canGoBack && (
        <>
          <p className="text-sm text-muted-foreground">
            Going back is possible for 24 hours. When the update changed the database, everything stored since then is
            lost, also changes to accounts and rights, everybody has to sign in again, and open invitations end.
          </p>
          <Button variant="outline" className="justify-self-start" disabled={isPending} onClick={() => mutate(run.id)}>
            Go back to the version from before
          </Button>
        </>
      )}
    </>
  );
}

function NextUpdate({ onStart }: { onStart: () => unknown }) {
  const [plan, setPlan] = useState<ServerPlan>();
  const [isAccepted, setIsAccepted] = useState(false);
  const { mutate, isPending, error, reset } = useMutation({
    mutationFn: ({ version }: ServerPlan) => api.updateServer(version, isAccepted),
    onSuccess: () => {
      setPlan(undefined);
      onStart();
    },
  });
  const check = async (version: string) => {
    setPlan(undefined);
    setIsAccepted(false);
    reset();
    setPlan(await api.checkServerUpdate(version));
  };
  return (
    <>
      <TextForm label="New version of the server" action="Check version" send={check} onSent={() => undefined} />
      {plan && (
        <>
          <p>
            {plan.version} can be installed. The console and new connections stop for some minutes, and sessions over
            the relay can break.
          </p>
          {plan.lasting_changes && (
            <Check
              label="This version changes the database for good. Install it anyway"
              checked={isAccepted}
              onChange={setIsAccepted}
            />
          )}
          <ErrorMessage error={error} />
          <Button
            className="justify-self-start"
            disabled={isPending || (plan.lasting_changes && !isAccepted)}
            onClick={() => mutate(plan)}
          >
            Update the server to {plan.version}
          </Button>
        </>
      )}
    </>
  );
}
