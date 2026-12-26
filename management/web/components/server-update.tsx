import { useMutation, useQuery } from "@tanstack/react-query";
import { useId, useState } from "react";

import { Check, Field, TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { WindowFields } from "@/components/update-policy";
import { api, type ServerPlan, type ServerRun, type ServerWindow } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

const POLL_MS = 3000;
/** How often the console looks whether the maintenance window opened or closed. */
const WINDOW_POLL_MS = 60_000;
const WINDOW_QUERY = {
  queryKey: ["updates", "server-window"],
  queryFn: api.serverWindow,
  refetchInterval: WINDOW_POLL_MS,
};
const MAX_REASON = 200;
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

const ownTimeZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;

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
    <>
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
      {server?.helper && <Maintenance onChange={refresh} />}
    </>
  );
}

function Maintenance({ onChange }: { onChange: () => unknown }) {
  const { data, error } = useQuery(WINDOW_QUERY);
  return (
    <section aria-labelledby="server-window" className="grid gap-2">
      <h2 id="server-window" className="font-semibold">
        Maintenance window
      </h2>
      <p className="text-sm text-muted-foreground">
        Outside of the window an update of the server needs a reason, which is kept in the audit log. Going back to the
        version from before is always possible.
      </p>
      {data?.window && <p>{data.open ? "The window is open now." : "The window is closed now."}</p>}
      {data && <WindowForm window={data.window} onChange={onChange} />}
      <ErrorMessage error={error} />
    </section>
  );
}

function WindowForm({ window, onChange }: { window: ServerWindow; onChange: () => unknown }) {
  const [isLimited, setIsLimited] = useState(window !== null);
  const [draft, setDraft] = useState(
    () => window ?? { days: [], from: "22:00", to: "04:00", time_zone: ownTimeZone() },
  );
  const save = useMutation({
    mutationFn: () => api.setServerWindow(isLimited ? { ...draft, time_zone: draft.time_zone.trim() } : null),
    onSuccess: onChange,
  });
  const zones = useId();
  const change = (part: Partial<typeof draft>) => {
    save.reset();
    setDraft((before) => ({ ...before, ...part }));
  };
  return (
    <form
      className="grid gap-3"
      onSubmit={(event) => {
        event.preventDefault();
        save.mutate();
      }}
    >
      <Check
        label="Update the server only in a window"
        checked={isLimited}
        onChange={(checked) => {
          save.reset();
          setIsLimited(checked);
        }}
      />
      {isLimited && (
        <>
          <WindowFields window={draft} change={change} />
          <Field
            label="Time zone"
            hint="A name like Europe/Berlin. The window follows its changes to summer time."
            list={zones}
            autoComplete="off"
            value={draft.time_zone}
            onChange={({ target }) => change({ time_zone: target.value })}
          />
          <datalist id={zones}>
            {Intl.supportedValuesOf("timeZone").map((name) => (
              <option key={name} value={name} />
            ))}
          </datalist>
        </>
      )}
      <ErrorMessage error={save.error} />
      <div className="flex items-center gap-3">
        <Button type="submit" variant="outline" disabled={save.isPending}>
          Save window
        </Button>
        <p role="status" className="text-sm">
          {save.isSuccess && "Saved"}
        </p>
      </div>
    </form>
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
  const [reason, setReason] = useState("");
  const maintenance = useQuery(WINDOW_QUERY);
  const isClosed = maintenance.data?.open === false;
  const { mutate, isPending, error, reset } = useMutation({
    mutationFn: ({ version }: ServerPlan) =>
      api.updateServer(version, isAccepted, isClosed ? reason.trim() : undefined),
    onSuccess: () => {
      setPlan(undefined);
      onStart();
    },
  });
  const check = async (version: string) => {
    setPlan(undefined);
    setIsAccepted(false);
    setReason("");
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
          {isClosed && (
            <Field
              label="Reason to update outside of the maintenance window"
              hint="The window is closed now. The reason is kept in the audit log."
              maxLength={MAX_REASON}
              value={reason}
              onChange={({ target }) => setReason(target.value)}
            />
          )}
          <ErrorMessage error={error ?? maintenance.error} />
          <Button
            className="justify-self-start"
            disabled={isPending || (plan.lasting_changes && !isAccepted) || (isClosed && !reason.trim())}
            onClick={() => mutate(plan)}
          >
            Update the server to {plan.version}
          </Button>
        </>
      )}
    </>
  );
}
