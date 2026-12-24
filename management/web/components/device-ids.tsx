import { useMutation, useQuery } from "@tanstack/react-query";

import { Panel } from "@/components/console";
import { TextForm } from "@/components/form";
import { ErrorMessage } from "@/components/message";
import { Button } from "@/components/ui/button";
import { api, ID_STATES, type Device } from "@/lib/api";
import { useRefresh } from "@/lib/use-refresh";
import { localTime } from "@/lib/utils";

/** Opens the ID of a device: the change that waits, the IDs it gave up and what happened before. */
export function DeviceIdPanel({ device }: { device: Device }) {
  return (
    <Panel
      title={`ID of ${device.rustdesk_id}`}
      description="The device registers the new ID itself. Owner, groups, address books and history stay."
      trigger={
        <Button variant="outline" size="sm" aria-label={`Change ID: ${device.rustdesk_id}`}>
          Change
        </Button>
      }
    >
      <DeviceIds id={device.id} />
    </Panel>
  );
}

function DeviceIds({ id }: { id: string }) {
  const refresh = useRefresh("device-ids", "devices");
  const ids = useQuery({ queryKey: ["device-ids", id], queryFn: () => api.deviceIds(id) });
  const free = useMutation({ mutationFn: (former: string) => api.freeDeviceId(id, former), onSettled: refresh });
  const { waiting, former = [], changes = [] } = ids.data ?? {};
  return (
    <>
      <ErrorMessage error={ids.error ?? free.error} />
      <p role="status" className="text-sm">
        {waiting &&
          `Waiting for the device to take ${waiting.new_id}. The ID is reserved until ${localTime(waiting.expires_at)}.`}
      </p>
      {ids.isSuccess && !waiting && (
        <TextForm label="New ID" action="Change ID" send={(newId) => api.changeDeviceId(id, newId)} onSent={refresh} />
      )}
      {former.length > 0 && (
        <section aria-label="Former IDs" className="grid gap-2">
          <h3 className="text-sm font-medium">Former IDs</h3>
          <p className="text-sm text-muted-foreground">No other device gets one of these until it is freed.</p>
          <ul className="grid gap-2">
            {former.map((old) => (
              <li key={old} className="flex items-center gap-2 text-sm">
                {old}
                <Button
                  variant="outline"
                  size="sm"
                  aria-label={`Free: ${old}`}
                  disabled={free.isPending}
                  onClick={() => free.mutate(old)}
                >
                  Free
                </Button>
              </li>
            ))}
          </ul>
        </section>
      )}
      {changes.length > 0 && (
        <section aria-label="Changes of the ID" className="grid gap-2">
          <h3 className="text-sm font-medium">Changes</h3>
          <ul className="grid gap-1 text-sm">
            {changes.map((change) => (
              <li key={change.number}>
                {change.old_id} to {change.new_id}: {ID_STATES[change.state]}, asked by {change.requested_by} on{" "}
                {localTime(change.requested_at)}
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}
